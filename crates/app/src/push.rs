//! Push orchestration over the [`RemoteClient`] boundary.
//!
//! The CLI resolves which registered remote to push to and constructs the
//! concrete client; this module owns refspec selection, fast-forward
//! planning, object closure collection, the compare-and-swap commands, and
//! updating local remote-tracking refs after an accepted push.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::str::FromStr;

use sekai_platform::{thread::ThreadRunner, time::Clock};
use sekai_remote_client::{RemoteClient, RemoteObject, RemotePushCommand, RemoteRef};
use sekai_storage::{BlobStore as _, DimNode, RegionNode, RootNode};
use sekai_util::{
    ChunkHash, Commit, CommitId, Ref, RefKind, RefName, Remote, RemoteName, Revision, RevisionBase,
    worktree::HeadState,
};

use crate::error::AppError;
use crate::fetch::{is_ancestor, owned_tracking_branch};
use crate::instance::SekaiInstance;

const fn push_error(message: String) -> AppError {
    AppError::Push {
        message,
        source: None,
    }
}

fn push_error_with_source(
    message: String,
    source: impl core::error::Error + Send + Sync + 'static,
) -> AppError {
    AppError::Push {
        message,
        source: Some(Box::new(source)),
    }
}

/// A destination named by a push refspec.
///
/// A short name is resolved against the source's ref kind when the push runs;
/// a fully qualified `refs/heads/...` or `refs/tags/...` name pins its
/// namespace at parse time. Remote-tracking refs cannot be pushed to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushDestination {
    text: String,
    name: RefName,
    kind: Option<RefKind>,
}

impl PushDestination {
    /// The destination as written.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The destination's short name.
    pub const fn name(&self) -> &RefName {
        &self.name
    }

    /// The namespace pinned by a full refname, or `None` for a short name.
    pub const fn kind(&self) -> Option<RefKind> {
        self.kind
    }
}

/// One `push` refspec: `[+][<source>][:<destination>]`.
///
/// `<source>` is any revision (`HEAD`, a commit ID, or a local ref name,
/// optionally with `~<n>`). An omitted destination pushes to a ref of the
/// same name; `:<destination>` and `--delete` delete a remote ref. A leading
/// `+` forces that ref's update even when it would not fast-forward.
///
/// Git's glob refspecs, negative refspecs, and special `@` destinations are
/// not adopted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushRefspec {
    text: String,
    source: Option<Revision>,
    destination: Option<PushDestination>,
    force: bool,
}

impl PushRefspec {
    /// The refspec as written.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Local revision to push, or `None` for a deletion refspec.
    pub const fn source(&self) -> Option<&Revision> {
        self.source.as_ref()
    }

    /// Remote ref to update, when the refspec names one.
    pub const fn destination(&self) -> Option<&PushDestination> {
        self.destination.as_ref()
    }

    /// Whether a leading `+` forces a non-fast-forward update.
    pub const fn force(&self) -> bool {
        self.force
    }

    /// Whether the refspec is a deletion (`:<destination>`).
    pub const fn is_delete(&self) -> bool {
        self.source.is_none()
    }
}

impl FromStr for PushRefspec {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        if raw.is_empty() {
            return Err(String::from("empty refspec"));
        }
        let (force, rest) = raw
            .strip_prefix('+')
            .map_or((false, raw), |rest| (true, rest));
        let (source_raw, destination_raw) = match rest.split_once(':') {
            Some((source, destination)) => (source, Some(destination)),
            None => (rest, None),
        };
        if destination_raw.is_some_and(str::is_empty) {
            return Err(format!("invalid refspec {raw:?}: destination is empty"));
        }
        let source = if source_raw.is_empty() {
            if destination_raw.is_none() {
                return Err(format!(
                    "invalid refspec {raw:?}: source and destination are both empty"
                ));
            }
            None
        } else {
            Some(
                Revision::parse(source_raw)
                    .map_err(|err| format!("invalid refspec {raw:?} source: {err}"))?,
            )
        };
        let destination = destination_raw
            .map(parse_destination)
            .transpose()
            .map_err(|err| format!("invalid refspec {raw:?} destination: {err}"))?;
        Ok(Self {
            text: String::from(raw),
            source,
            destination,
            force,
        })
    }
}

fn parse_destination(raw: &str) -> Result<PushDestination, String> {
    if raw.starts_with("refs/") {
        let reference = Ref::from_full(raw).map_err(|err| format!("{err}"))?;
        if reference.kind == RefKind::Remote {
            return Err(String::from("must name a branch or tag"));
        }
        return Ok(PushDestination {
            text: String::from(raw),
            name: reference.name,
            kind: Some(reference.kind),
        });
    }
    let name = RefName::parse(raw).map_err(|err| format!("{err}"))?;
    Ok(PushDestination {
        text: String::from(raw),
        name,
        kind: None,
    })
}

/// Options for one push to one registered remote.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent Git switches mirroring the CLI push flags"
)]
#[derive(Debug, Clone, Default)]
pub struct PushOptions {
    /// Explicit refspecs; empty pushes HEAD's branch.
    pub refspecs: Vec<PushRefspec>,
    /// Allow non-fast-forward updates.
    pub force: bool,
    /// Interpret refspecs as remote refs to delete.
    pub delete: bool,
    /// Also push every local tag.
    pub tags: bool,
    /// Push every local branch.
    pub all: bool,
    /// Report planned changes without sending objects or moving refs.
    pub dry_run: bool,
}

/// One ref update planned or applied by a push.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushChange {
    /// Local source ref, when the source was a named ref.
    pub source: Option<Ref>,
    /// Remote ref to update.
    pub destination: Ref,
    /// Commit the remote ref named before the push, if it existed.
    pub old: Option<CommitId>,
    /// Commit the remote ref names after the push, or `None` on deletion.
    pub new: Option<CommitId>,
    /// Whether this update was forced.
    pub force: bool,
}

/// Everything one push contributed to a remote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushReport {
    /// Registered remote pushed to.
    pub remote: Remote,
    /// Planned or applied ref updates, selected refs in request order.
    pub changes: Vec<PushChange>,
    /// Whether this run was a dry run.
    pub dry_run: bool,
}

/// One selected local ref and its remote destination.
#[derive(Debug)]
struct PushBinding {
    source: Option<Ref>,
    target: Option<CommitId>,
    destination: Ref,
    force: bool,
}

fn validate_push_options(options: &PushOptions) -> Result<(), AppError> {
    if options.all && !options.refspecs.is_empty() {
        return Err(push_error(String::from(
            "--all cannot be combined with refspecs",
        )));
    }
    if options.all && options.delete {
        return Err(push_error(String::from(
            "--all cannot be combined with --delete",
        )));
    }
    if options.tags && options.delete {
        return Err(push_error(String::from(
            "--tags cannot be combined with --delete",
        )));
    }
    if options.delete && options.refspecs.is_empty() {
        return Err(push_error(String::from(
            "--delete requires at least one ref name",
        )));
    }
    Ok(())
}

impl<S: crate::SekaiStore, T: ThreadRunner, B: Clock> SekaiInstance<S, T, B> {
    /// Push selected local refs and the object closure they need to `remote`
    /// through `client`, as `git push` does.
    pub async fn push<C: RemoteClient>(
        &mut self,
        remote: &Remote,
        client: &C,
        options: &PushOptions,
    ) -> Result<PushReport, AppError> {
        validate_push_options(options)?;
        let advertised = client.list_refs().await?;
        let bindings = self.select_push_bindings(&advertised, options).await?;
        let changes = self.plan_push_changes(&advertised, bindings).await?;

        let changed: Vec<PushChange> = changes
            .iter()
            .filter(|change| change.old != change.new)
            .cloned()
            .collect();
        if !changed.is_empty() && !options.dry_run {
            let objects = collect_push_objects(self, remote, &advertised, &changed).await?;
            let commands: Vec<RemotePushCommand> = changed
                .iter()
                .map(|change| RemotePushCommand {
                    name: change.destination.clone(),
                    old: change.old,
                    new: change.new,
                    force: change.force,
                })
                .collect();
            client.push(&commands, objects).await?;
            update_remote_tracking(self, remote, &changed).await?;
        }

        Ok(PushReport {
            remote: remote.clone(),
            changes,
            dry_run: options.dry_run,
        })
    }

    async fn select_push_bindings(
        &self,
        advertised: &[RemoteRef],
        options: &PushOptions,
    ) -> Result<Vec<PushBinding>, AppError> {
        let mut bindings = Vec::new();
        if options.all {
            for branch in self.list_branches().await? {
                if let Some(commit) = branch.commit {
                    let reference = Ref::branch(branch.name);
                    bindings.push(PushBinding {
                        source: Some(reference.clone()),
                        target: Some(commit),
                        destination: reference,
                        force: options.force,
                    });
                }
            }
            if options.tags {
                push_all_tags(self, &mut bindings, options.force).await?;
            }
            return dedup_bindings(bindings);
        }

        if options.delete {
            for spec in &options.refspecs {
                let destination = delete_destination(spec, advertised)?;
                bindings.push(PushBinding {
                    source: None,
                    target: None,
                    destination,
                    force: options.force || spec.force(),
                });
            }
            return dedup_bindings(bindings);
        }

        if options.refspecs.is_empty() {
            if options.tags {
                push_all_tags(self, &mut bindings, options.force).await?;
                return dedup_bindings(bindings);
            }
            let head = self.head().await?;
            match head {
                HeadState::Attached { branch, commit } => {
                    let reference = Ref::branch(branch);
                    bindings.push(PushBinding {
                        source: Some(reference.clone()),
                        target: Some(commit),
                        destination: reference,
                        force: options.force,
                    });
                }
                HeadState::Detached { .. } => {
                    return Err(push_error(String::from(
                        "you are not currently on a branch; push an explicit refspec",
                    )));
                }
                HeadState::Unborn { branch } => {
                    return Err(push_error(format!(
                        "your current branch '{branch}' does not have any commits yet"
                    )));
                }
            }
            return Ok(bindings);
        }

        for spec in &options.refspecs {
            if spec.is_delete() {
                bindings.push(PushBinding {
                    source: None,
                    target: None,
                    destination: delete_destination(spec, advertised)?,
                    force: options.force || spec.force(),
                });
                continue;
            }
            let (source, target) = match spec.source() {
                Some(revision) => resolve_source(self, revision).await?,
                None => (None, None),
            };
            let destination = match spec.destination() {
                Some(destination) => resolve_explicit_destination(destination, source.as_ref())?,
                None => infer_destination(source.as_ref())?,
            };
            if destination.kind == RefKind::Remote {
                return Err(push_error(format!(
                    "cannot push to remote-tracking ref {destination}; specify a branch or tag"
                )));
            }
            bindings.push(PushBinding {
                source,
                target,
                destination,
                force: options.force || spec.force(),
            });
        }
        if options.tags {
            push_all_tags(self, &mut bindings, options.force).await?;
        }
        dedup_bindings(bindings)
    }

    async fn plan_push_changes(
        &self,
        advertised: &[RemoteRef],
        bindings: Vec<PushBinding>,
    ) -> Result<Vec<PushChange>, AppError> {
        let mut changes = Vec::with_capacity(bindings.len());
        for binding in bindings {
            let advertised_entry = advertised
                .iter()
                .find(|entry| entry.name == binding.destination);
            let old = advertised_entry.map(|entry| entry.commit);
            if binding.target.is_none() {
                let is_active = advertised_entry.is_some_and(|entry| entry.active)
                    || (binding.destination.kind == RefKind::Branch
                        && binding.destination.name.as_str() == sekai_util::DEFAULT_REF_NAME);
                if is_active {
                    return Err(push_error(format!(
                        "refusing to delete the active ref {}",
                        binding.destination
                    )));
                }
                if old.is_none() {
                    return Err(push_error(format!(
                        "unable to delete '{}': remote ref does not exist",
                        binding.destination.name
                    )));
                }
            }
            if let (Some(old_commit), Some(new_commit)) = (old, binding.target)
                && old_commit != new_commit
                && !binding.force
            {
                match binding.destination.kind {
                    RefKind::Tag => {
                        return Err(push_error(format!(
                            "refusing to clobber existing tag '{}'; use --force to replace it",
                            binding.destination.name
                        )));
                    }
                    RefKind::Branch | RefKind::Remote => {
                        let old_known = self.lookup_commit(old_commit).await?.is_some();
                        if !old_known {
                            return Err(push_error(format!(
                                "cannot verify fast-forward update to {}: remote commit {} is not stored locally; fetch first",
                                binding.destination, old_commit
                            )));
                        }
                        let fast_forward = is_ancestor(self, old_commit, new_commit)
                            .await
                            .map_err(|err| {
                                push_error_with_source(
                                    format!(
                                        "failed to check update of {}: {err}",
                                        binding.destination
                                    ),
                                    err,
                                )
                            })?;
                        if !fast_forward {
                            return Err(push_error(format!(
                                "non-fast-forward update to {}: {} is not an ancestor of {}; use --force",
                                binding.destination, old_commit, new_commit
                            )));
                        }
                    }
                }
            }
            changes.push(PushChange {
                source: binding.source,
                destination: binding.destination,
                old,
                new: binding.target,
                force: binding.force,
            });
        }
        Ok(changes)
    }
}

async fn push_all_tags<S: crate::SekaiStore, T: ThreadRunner, B: Clock>(
    instance: &SekaiInstance<S, T, B>,
    bindings: &mut Vec<PushBinding>,
    force: bool,
) -> Result<(), AppError> {
    for tag in instance.list_tags().await? {
        bindings.push(PushBinding {
            source: Some(tag.name.clone()),
            target: Some(tag.commit),
            destination: tag.name,
            force,
        });
    }
    Ok(())
}

fn delete_destination(spec: &PushRefspec, advertised: &[RemoteRef]) -> Result<Ref, AppError> {
    if spec.destination().is_some() && spec.source().is_some() {
        return Err(push_error(format!(
            "invalid deletion refspec {:?}: --delete takes a ref name, not <source>:<destination>",
            spec.as_str()
        )));
    }
    let destination = if let Some(destination) = spec.destination() {
        destination.clone()
    } else {
        let Some(revision) = spec.source() else {
            return Err(push_error(format!(
                "invalid deletion refspec {:?}: missing ref name",
                spec.as_str()
            )));
        };
        let name = match revision.base() {
            RevisionBase::Name(name) => name.clone(),
            RevisionBase::ShortCommit(prefix) => RefName::parse(prefix).map_err(|err| {
                push_error(format!(
                    "invalid deletion refspec {:?}: {err}",
                    spec.as_str()
                ))
            })?,
            RevisionBase::Head | RevisionBase::Commit(_) => {
                return Err(push_error(format!(
                    "invalid deletion refspec {:?}: expected a ref name",
                    spec.as_str()
                )));
            }
        };
        let raw = name.as_str();
        if raw.starts_with("refs/") {
            let reference = Ref::from_full(raw)
                .map_err(|err| push_error(format!("invalid deletion ref {raw:?}: {err}")))?;
            if reference.kind == RefKind::Remote {
                return Err(push_error(format!(
                    "cannot delete remote-tracking ref {reference}"
                )));
            }
            return Ok(reference);
        }
        PushDestination {
            text: String::from(raw),
            name,
            kind: None,
        }
    };
    if let Some(kind) = destination.kind() {
        return match kind {
            RefKind::Branch => Ok(Ref::branch(destination.name().clone())),
            RefKind::Tag => Ok(Ref::tag(destination.name().clone())),
            RefKind::Remote => Err(push_error(String::from(
                "cannot delete a remote-tracking ref",
            ))),
        };
    }
    let short = destination.name();
    let has_branch = advertised
        .iter()
        .any(|entry| entry.name.kind == RefKind::Branch && &entry.name.name == short);
    let has_tag = advertised
        .iter()
        .any(|entry| entry.name.kind == RefKind::Tag && &entry.name.name == short);
    if has_tag && !has_branch {
        Ok(Ref::tag(short.clone()))
    } else {
        Ok(Ref::branch(short.clone()))
    }
}

fn resolve_explicit_destination(
    destination: &PushDestination,
    source: Option<&Ref>,
) -> Result<Ref, AppError> {
    if let Some(kind) = destination.kind() {
        return match kind {
            RefKind::Branch => Ok(Ref::branch(destination.name().clone())),
            RefKind::Tag => Ok(Ref::tag(destination.name().clone())),
            RefKind::Remote => Err(push_error(String::from(
                "cannot push to a remote-tracking ref",
            ))),
        };
    }
    let kind = match source {
        Some(reference) if reference.kind == RefKind::Tag => RefKind::Tag,
        _ => RefKind::Branch,
    };
    Ok(match kind {
        RefKind::Branch => Ref::branch(destination.name().clone()),
        RefKind::Tag => Ref::tag(destination.name().clone()),
        RefKind::Remote => {
            return Err(push_error(String::from(
                "cannot push to a remote-tracking ref",
            )));
        }
    })
}

fn infer_destination(source: Option<&Ref>) -> Result<Ref, AppError> {
    match source {
        Some(reference) if reference.kind != RefKind::Remote => Ok(reference.clone()),
        Some(reference) => Err(push_error(format!(
            "cannot push remote-tracking ref {reference} without a destination"
        ))),
        None => Err(push_error(String::from(
            "destination ref is required when the source is not a local branch or tag",
        ))),
    }
}

async fn resolve_source<S: crate::SekaiStore, T: ThreadRunner, B: Clock>(
    instance: &SekaiInstance<S, T, B>,
    revision: &Revision,
) -> Result<(Option<Ref>, Option<CommitId>), AppError> {
    let (reference, commit) = match revision.base() {
        RevisionBase::Head => match instance.head().await? {
            HeadState::Attached { branch, commit } => {
                let reference = Ref::branch(branch);
                (Some(reference), commit)
            }
            HeadState::Detached { commit } => (None, commit),
            HeadState::Unborn { branch } => {
                return Err(push_error(format!(
                    "your current branch '{branch}' does not have any commits yet"
                )));
            }
        },
        RevisionBase::Commit(id) => {
            if instance.lookup_commit(*id).await?.is_none() {
                return Err(push_error(format!("unknown commit: {id}")));
            }
            (None, *id)
        }
        RevisionBase::Name(name) => {
            let record = resolve_local_ref(instance, name).await?;
            (Some(record.name), record.commit)
        }
        RevisionBase::ShortCommit(prefix) => {
            let matched = match RefName::parse(prefix) {
                Ok(name) => matching_local_refs(instance, &name).await?,
                Err(_) => Vec::new(),
            };
            match matched.as_slice() {
                [] => {
                    let commit = instance.resolve_revision(revision).await?;
                    return Ok((None, Some(commit)));
                }
                [record] => (Some(record.name.clone()), record.commit),
                _ => return Err(ambiguous_ref_error(prefix, &matched)),
            }
        }
    };
    let mut target = commit;
    for _ in 0..revision.ancestor() {
        let record = instance
            .lookup_commit(target)
            .await?
            .ok_or_else(|| push_error(format!("unknown commit: {target}")))?;
        let parent = record
            .parents
            .first()
            .copied()
            .ok_or_else(|| push_error(format!("unknown revision: {revision}")))?;
        target = parent;
    }
    let source = if revision.ancestor() == 0 {
        reference
    } else {
        None
    };
    Ok((source, Some(target)))
}

async fn matching_local_refs<S: crate::SekaiStore, T: ThreadRunner, B: Clock>(
    instance: &SekaiInstance<S, T, B>,
    name: &RefName,
) -> Result<Vec<sekai_util::CommitRef>, AppError> {
    let raw = name.as_str();
    let mut candidates = Vec::new();
    if let Ok(reference) = Ref::from_full(raw) {
        candidates.push(reference);
    }
    if let Ok(reference) = Ref::from_full(&format!("refs/{raw}"))
        && !candidates.contains(&reference)
    {
        candidates.push(reference);
    }
    for reference in [
        Ref::tag(name.clone()),
        Ref::branch(name.clone()),
        Ref::remote(name.clone()),
    ] {
        if !candidates.contains(&reference) {
            candidates.push(reference);
        }
    }
    let mut matched = Vec::new();
    for candidate in candidates {
        if let Some(record) = instance.lookup_ref(&candidate).await? {
            matched.push(record);
        }
    }
    Ok(matched)
}

fn ambiguous_ref_error(name: &str, matched: &[sekai_util::CommitRef]) -> AppError {
    let mut listed = String::new();
    for (index, record) in matched.iter().enumerate() {
        if index > 0 {
            listed.push_str(", ");
        }
        listed.push_str(&record.name.full_name());
    }
    push_error(format!("refname '{name}' is ambiguous: {listed}"))
}

async fn resolve_local_ref<S: crate::SekaiStore, T: ThreadRunner, B: Clock>(
    instance: &SekaiInstance<S, T, B>,
    name: &RefName,
) -> Result<sekai_util::CommitRef, AppError> {
    let mut matched = matching_local_refs(instance, name).await?;
    match matched.len() {
        0 => Err(push_error(format!(
            "src refspec '{name}' does not match any local ref"
        ))),
        1 => Ok(matched.remove(0)),
        _ => Err(ambiguous_ref_error(name.as_str(), &matched)),
    }
}

fn dedup_bindings(bindings: Vec<PushBinding>) -> Result<Vec<PushBinding>, AppError> {
    let mut seen: BTreeMap<Ref, (Option<CommitId>, usize)> = BTreeMap::new();
    let mut out: Vec<PushBinding> = Vec::with_capacity(bindings.len());
    for binding in bindings {
        if let Some(&(target, index)) = seen.get(&binding.destination) {
            if target != binding.target {
                return Err(push_error(format!(
                    "refspecs update {} from two different commits",
                    binding.destination
                )));
            }
            out[index].force |= binding.force;
            continue;
        }
        seen.insert(binding.destination.clone(), (binding.target, out.len()));
        out.push(binding);
    }
    Ok(out)
}

/// Collect the object closure the changed tips need, minus what the
/// remote's advertised tips and the local remote-tracking refs of `remote`
/// already cover.
///
/// Only the tips are treated as server-known commits: the server has every
/// ancestor of an advertised ref, so a seek through the wanted history can
/// stop at a tip without walking the remote's entire history on each push.
async fn collect_push_objects<S: crate::SekaiStore, T: ThreadRunner, B: Clock>(
    instance: &SekaiInstance<S, T, B>,
    remote: &Remote,
    advertised: &[RemoteRef],
    changes: &[PushChange],
) -> Result<Vec<RemoteObject>, AppError> {
    let wants: BTreeSet<CommitId> = changes.iter().filter_map(|change| change.new).collect();
    if wants.is_empty() {
        return Ok(Vec::new());
    }

    let mut have_tips: BTreeSet<CommitId> = advertised.iter().map(|entry| entry.commit).collect();
    let mut registered: Vec<RemoteName> = instance
        .list_remotes()
        .await?
        .into_iter()
        .map(|record| record.name)
        .collect();
    if !registered.contains(&remote.name) {
        registered.push(remote.name.clone());
    }
    for record in instance.list_remote_refs().await? {
        if owned_tracking_branch(record.name.name.as_str(), &remote.name, &registered).is_some() {
            have_tips.insert(record.commit);
        }
    }

    let mut have_commit_records: BTreeMap<CommitId, Commit> = BTreeMap::new();
    for id in &have_tips {
        if let Some(commit) = instance.lookup_commit(*id).await? {
            have_commit_records.insert(*id, commit);
        }
    }
    let have_commits: BTreeSet<CommitId> = have_commit_records.keys().copied().collect();

    let mut want_commits: BTreeMap<CommitId, Commit> = BTreeMap::new();
    let mut stack: Vec<CommitId> = wants.iter().copied().collect();
    while let Some(id) = stack.pop() {
        if want_commits.contains_key(&id) || have_commits.contains(&id) {
            continue;
        }
        let commit = instance.lookup_commit(id).await?.ok_or_else(|| {
            push_error(format!(
                "wanted commit {id} is missing from the local store"
            ))
        })?;
        if commit.parents.len() > 1 {
            return Err(push_error(format!(
                "commit {} has multiple parents; merge commits are not supported",
                commit.id
            )));
        }
        stack.extend(commit.parents.iter().copied());
        want_commits.insert(id, commit);
    }

    let have_trees = collect_have_tree_sets(instance, &have_commit_records).await?;

    let want_roots: BTreeSet<_> = want_commits.values().map(|commit| commit.root).collect();
    let mut send_roots: BTreeMap<_, RootNode> = BTreeMap::new();
    let mut pending_dims = BTreeSet::new();
    for root in want_roots {
        if have_trees.roots.contains(&root) {
            continue;
        }
        let node = instance.read_root_node(root).await?;
        for entry in node.entries() {
            let hash = entry.hash();
            if !have_trees.dims.contains(&hash) {
                pending_dims.insert(hash);
            }
        }
        send_roots.insert(root, node);
    }

    let dim_hashes: Vec<_> = pending_dims.iter().copied().collect();
    let dim_nodes = instance.read_dim_nodes(&dim_hashes).await?;
    let mut send_dims: BTreeMap<_, DimNode> = BTreeMap::new();
    let mut pending_regions = BTreeSet::new();
    for (hash, node) in dim_hashes.into_iter().zip(dim_nodes) {
        for entry in node.entries() {
            let child = entry.hash();
            if !have_trees.regions.contains(&child) {
                pending_regions.insert(child);
            }
        }
        send_dims.insert(hash, node);
    }

    let region_hashes: Vec<_> = pending_regions.iter().copied().collect();
    let region_nodes = instance.read_region_nodes(&region_hashes).await?;
    let mut send_regions: BTreeMap<_, RegionNode> = BTreeMap::new();
    let mut pending_blobs: BTreeSet<ChunkHash> = BTreeSet::new();
    for (hash, node) in region_hashes.into_iter().zip(region_nodes) {
        for entry in node.entries() {
            if !have_trees.blobs.contains(&entry.hash) {
                pending_blobs.insert(entry.hash);
            }
        }
        send_regions.insert(hash, node);
    }

    let mut blobs: BTreeMap<ChunkHash, Vec<u8>> = BTreeMap::new();
    let blob_store = instance.store().blob();
    for hash in pending_blobs {
        let mut payload = Vec::new();
        blob_store.fetch_into(&hash, &mut payload).await?;
        blobs.insert(hash, payload);
    }

    let mut objects = Vec::new();
    for (hash, payload) in blobs {
        objects.push(RemoteObject::Blob { hash, payload });
    }
    for (hash, node) in send_regions {
        objects.push(RemoteObject::Region {
            hash,
            payload: node.encode(),
        });
    }
    for (hash, node) in send_dims {
        objects.push(RemoteObject::Dim {
            hash,
            payload: node.encode(),
        });
    }
    for (hash, node) in send_roots {
        objects.push(RemoteObject::Root {
            hash,
            payload: node.encode(),
        });
    }
    for commit in want_commits.into_values() {
        objects.push(RemoteObject::Commit(commit));
    }
    Ok(objects)
}

#[derive(Default)]
struct ObjectSets {
    roots: BTreeSet<sekai_util::RootHash>,
    dims: BTreeSet<sekai_util::DimHash>,
    regions: BTreeSet<sekai_util::RegionHash>,
    blobs: BTreeSet<ChunkHash>,
}

async fn collect_have_tree_sets<S: crate::SekaiStore, T: ThreadRunner, B: Clock>(
    instance: &SekaiInstance<S, T, B>,
    commits: &BTreeMap<CommitId, Commit>,
) -> Result<ObjectSets, AppError> {
    let mut sets = ObjectSets::default();
    let mut pending_roots: BTreeSet<_> = commits.values().map(|commit| commit.root).collect();
    let mut dims_to_read = BTreeSet::new();
    for root in core::mem::take(&mut pending_roots) {
        if !sets.roots.insert(root) {
            continue;
        }
        let node = instance.read_root_node(root).await?;
        for entry in node.entries() {
            dims_to_read.insert(entry.hash());
        }
    }
    let dim_hashes: Vec<_> = dims_to_read.iter().copied().collect();
    let dim_nodes = instance.read_dim_nodes(&dim_hashes).await?;
    let mut regions_to_read = BTreeSet::new();
    for (hash, node) in dim_hashes.into_iter().zip(dim_nodes) {
        if !sets.dims.insert(hash) {
            continue;
        }
        for entry in node.entries() {
            regions_to_read.insert(entry.hash());
        }
    }
    let region_hashes: Vec<_> = regions_to_read.iter().copied().collect();
    let region_nodes = instance.read_region_nodes(&region_hashes).await?;
    for (hash, node) in region_hashes.into_iter().zip(region_nodes) {
        if !sets.regions.insert(hash) {
            continue;
        }
        for entry in node.entries() {
            sets.blobs.insert(entry.hash);
        }
    }
    Ok(sets)
}

async fn update_remote_tracking<S: crate::SekaiStore, T: ThreadRunner, B: Clock>(
    instance: &mut SekaiInstance<S, T, B>,
    remote: &Remote,
    changes: &[PushChange],
) -> Result<(), AppError> {
    for change in changes {
        if change.destination.kind != RefKind::Branch {
            continue;
        }
        let short = format!("{}/{}", remote.name.as_str(), change.destination.name);
        let name = RefName::parse(&short)
            .map_err(|err| push_error(format!("invalid remote-tracking ref {short:?}: {err}")))?;
        let tracking = Ref::remote(name);
        match change.new {
            Some(commit) => {
                instance
                    .update_ref(&tracking, commit)
                    .await
                    .map_err(|err| {
                        let message = format!("failed to update {tracking}: {err}");
                        push_error_with_source(message, err)
                    })?;
            }
            None => {
                instance.delete_ref(&tracking).await.map_err(|err| {
                    let message = format!("failed to delete {tracking}: {err}");
                    push_error_with_source(message, err)
                })?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;

    fn refspec(raw: &str) -> PushRefspec {
        raw.parse().unwrap()
    }

    #[test]
    fn rejects_conflicting_push_options() {
        let cases = [
            (
                PushOptions {
                    all: true,
                    delete: true,
                    ..PushOptions::default()
                },
                "--all cannot be combined with --delete",
            ),
            (
                PushOptions {
                    all: true,
                    refspecs: vec![refspec("main")],
                    ..PushOptions::default()
                },
                "--all cannot be combined with refspecs",
            ),
            (
                PushOptions {
                    tags: true,
                    delete: true,
                    refspecs: vec![refspec("old")],
                    ..PushOptions::default()
                },
                "--tags cannot be combined with --delete",
            ),
            (
                PushOptions {
                    delete: true,
                    ..PushOptions::default()
                },
                "--delete requires at least one ref name",
            ),
        ];
        for (options, expected) in cases {
            let err = validate_push_options(&options).unwrap_err();
            assert!(err.to_string().contains(expected), "{err}");
        }
        assert!(
            validate_push_options(&PushOptions {
                tags: true,
                refspecs: vec![refspec("main")],
                ..PushOptions::default()
            })
            .is_ok()
        );
    }
}
