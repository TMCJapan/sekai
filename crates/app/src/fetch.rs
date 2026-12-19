//! Fetch orchestration over the [`RemoteClient`] boundary.
//!
//! The CLI resolves which registered remotes to fetch and constructs the
//! concrete client; this module owns ref selection, object receive and
//! verification, and the two-phase ref update plan.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::str::FromStr;

use sekai_platform::{thread::ThreadRunner, time::Clock};
use sekai_remote_client::{RemoteClient, RemoteObject, RemoteRef};
use sekai_storage::{DimNode, RegionNode, RootNode, TreeNodes};
use sekai_util::{ChunkHash, Commit, CommitId, Ref, RefKind, RefName, Remote};

use crate::error::AppError;
use crate::instance::SekaiInstance;

/// One `fetch` refspec: `[+]<source>[:<destination>]`.
///
/// The source is a ref name, short or qualified (`main`, `refs/heads/main`,
/// `origin/main`). A destination must be a qualified remote-tracking ref
/// under `refs/remotes/` (`refs/remotes/<remote>/<name>`): `fetch` never
/// moves local branches or tags. Git's glob patterns, negative refspecs,
/// and object-ID sources are not adopted; `+` forces the destination update
/// even when it would not fast-forward.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchRefspec {
    text: String,
    source: RefName,
    destination: Option<Ref>,
    force: bool,
}

impl FetchRefspec {
    /// The refspec as written.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Remote-side ref to fetch.
    pub const fn source(&self) -> &RefName {
        &self.source
    }

    /// Remote-tracking ref to update, when the refspec names one.
    pub const fn destination(&self) -> Option<&Ref> {
        self.destination.as_ref()
    }

    /// Whether a leading `+` forces a non-fast-forward update.
    pub const fn force(&self) -> bool {
        self.force
    }
}

impl FromStr for FetchRefspec {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let (force, rest) = raw
            .strip_prefix('+')
            .map_or((false, raw), |rest| (true, rest));
        let (source, destination) = match rest.split_once(':') {
            Some((source, destination)) => (source, Some(destination)),
            None => (rest, None),
        };
        let source = RefName::parse(source)
            .map_err(|err| format!("invalid refspec {raw:?} source: {err}"))?;
        let destination = destination
            .map(|destination| {
                let parsed = Ref::from_full(destination)
                    .map_err(|err| format!("invalid refspec {raw:?} destination: {err}"))?;
                if parsed.kind == RefKind::Remote {
                    Ok(parsed)
                } else {
                    Err(format!(
                        "invalid refspec {raw:?} destination: must be a remote-tracking ref \
                         under refs/remotes/"
                    ))
                }
            })
            .transpose()?;
        Ok(Self {
            text: String::from(raw),
            source,
            destination,
            force,
        })
    }
}

/// Options for one fetch of one registered remote.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent Git switches mirroring the CLI fetch flags"
)]
#[derive(Debug, Clone, Default)]
pub struct FetchOptions {
    /// Explicit refspecs; empty selects every advertised ref.
    pub refspecs: Vec<FetchRefspec>,
    /// Add every advertised tag even when explicit refspecs are given.
    pub tags: bool,
    /// Skip advertised tags.
    pub no_tags: bool,
    /// Allow non-fast-forward updates.
    pub force: bool,
    /// Delete stale remote-tracking refs under this remote.
    pub prune: bool,
    /// Report planned changes without writing objects or refs.
    pub dry_run: bool,
}

/// One ref update planned by a fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchChange {
    /// Remote-side ref.
    pub source: Ref,
    /// Local ref to update.
    pub destination: Ref,
    /// Previous commit, if any.
    pub old: Option<CommitId>,
    /// New commit.
    pub new: CommitId,
}

/// One stale remote-tracking ref planned for pruning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchPrune {
    /// Ref name.
    pub name: Ref,
    /// Commit the ref pointed at.
    pub commit: CommitId,
}

/// Everything one remote contributed to a fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchReport {
    /// Registered remote fetched.
    pub remote: Remote,
    /// Planned or applied ref updates.
    pub changes: Vec<FetchChange>,
    /// Planned or applied prunes.
    pub pruned: Vec<FetchPrune>,
    /// Whether this run was a dry run.
    pub dry_run: bool,
}

/// One selected remote ref and its local destination.
#[derive(Debug)]
struct RefBinding {
    source: Ref,
    target: CommitId,
    destination: Ref,
    force: bool,
}

const fn fetch_error(message: String) -> AppError {
    AppError::Fetch(message)
}

impl<S: crate::SekaiStore, T: ThreadRunner, B: Clock> SekaiInstance<S, T, B> {
    /// Fetch objects and update remote-tracking refs from `remote` through
    /// `client`.
    ///
    /// The client is a concrete transport behind [`RemoteClient`]; this
    /// method owns selection, verification, storage, and ref planning.
    pub async fn fetch<C: RemoteClient>(
        &mut self,
        remote: &Remote,
        client: &C,
        options: &FetchOptions,
    ) -> Result<FetchReport, AppError> {
        Ok(self.fetch_advertised(remote, client, options).await?.0)
    }

    /// Fetch like [`Self::fetch`], also returning the remote's advertised
    /// refs (including which one is marked active), so a caller such as
    /// `clone` can choose the branch to check out without a second
    /// advertisement round trip.
    pub async fn fetch_advertised<C: RemoteClient>(
        &mut self,
        remote: &Remote,
        client: &C,
        options: &FetchOptions,
    ) -> Result<(FetchReport, Vec<RemoteRef>), AppError> {
        let advertised = client.list_refs().await?;
        let bindings = select_refs(&advertised, remote, options)?;
        let local_commits = self.list_commits().await?;
        let local_ids: BTreeSet<CommitId> = local_commits.iter().map(|commit| commit.id).collect();
        let wants: BTreeSet<CommitId> = bindings
            .iter()
            .filter(|binding| !local_ids.contains(&binding.target))
            .map(|binding| binding.target)
            .collect();

        if !wants.is_empty() && !options.dry_run {
            let want: Vec<CommitId> = wants.iter().copied().collect();
            let have: Vec<CommitId> = local_ids.iter().copied().collect();
            let objects = client.get_commits(&want, &have).await?;
            receive_objects(self, objects).await?;
            validate_wants(self, &wants).await?;
        }

        let pruned = plan_prune(self, remote, &advertised, &bindings, options).await?;
        let changes = plan_ref_updates(self, &bindings, options).await?;
        if !options.dry_run {
            for change in &changes {
                if change.old != Some(change.new) {
                    self.update_ref(&change.destination, change.new)
                        .await
                        .map_err(|err| {
                            fetch_error(format!("failed to update {}: {err}", change.destination))
                        })?;
                }
            }
            for prune in &pruned {
                self.delete_ref(&prune.name)
                    .await
                    .map_err(|err| fetch_error(format!("failed to prune {}: {err}", prune.name)))?;
            }
        }

        Ok((
            FetchReport {
                remote: remote.clone(),
                changes,
                pruned,
                dry_run: options.dry_run,
            },
            advertised,
        ))
    }
}

/// Decode, verify, and store one fetched object closure.
///
/// Transport implementations validate individual records before returning
/// them through [`RemoteClient::get_commits`]; this phase verifies that the
/// resulting closure is complete against what the local store already holds,
/// then stores blobs durably before metadata names them.
async fn receive_objects<S: crate::SekaiStore, T: ThreadRunner, B: Clock>(
    instance: &mut SekaiInstance<S, T, B>,
    objects: Vec<RemoteObject>,
) -> Result<(), AppError> {
    let mut nodes = TreeNodes::default();
    let mut commits: BTreeMap<CommitId, Commit> = BTreeMap::new();
    let mut blobs: Vec<(ChunkHash, Vec<u8>)> = Vec::new();
    let mut received_blobs = BTreeSet::new();
    for object in objects {
        match object {
            RemoteObject::Blob { hash, payload } => {
                received_blobs.insert(hash);
                blobs.push((hash, payload));
            }
            RemoteObject::Root { hash, payload } => {
                nodes.root.insert(hash, payload);
            }
            RemoteObject::Dim { hash, payload } => {
                nodes.dim.insert(hash, payload);
            }
            RemoteObject::Region { hash, payload } => {
                nodes.region.insert(hash, payload);
            }
            RemoteObject::Commit(commit) => {
                commits.insert(commit.id, commit);
            }
        }
    }
    for commit in commits.values() {
        if commit.parents.len() > 1 {
            return Err(fetch_error(format!(
                "fetched commit {} has multiple parents; merge commits are not supported",
                commit.id
            )));
        }
    }
    let new_blobs = instance.put_blobs(blobs).await?;
    if new_blobs > 0 {
        instance
            .sync_blobs()
            .await
            .map_err(|err| fetch_error(format!("failed to sync fetched blobs: {err}")))?;
    }
    validate_closure(instance, &commits, &nodes, &received_blobs).await?;
    let ordered = order_commits(commits)?;
    instance
        .receive_objects(&ordered, &nodes)
        .await
        .map_err(|err| fetch_error(format!("failed to store fetched objects: {err}")))?;
    Ok(())
}

/// Verify that every received commit's tree and blob closure is complete,
/// using received objects and the local store together, before any
/// metadata names them.
///
/// Locally stored nodes were validated when stored, so a subtree already
/// present locally is only checked for existence and not walked again.
async fn validate_closure<S: crate::SekaiStore, T: ThreadRunner, B: Clock>(
    instance: &SekaiInstance<S, T, B>,
    commits: &BTreeMap<CommitId, Commit>,
    nodes: &TreeNodes,
    received_blobs: &BTreeSet<ChunkHash>,
) -> Result<(), AppError> {
    for commit in commits.values() {
        for parent in &commit.parents {
            if !commits.contains_key(parent) && instance.lookup_commit(*parent).await?.is_none() {
                return Err(fetch_error(format!(
                    "fetched commit {} references missing parent {parent}",
                    commit.id
                )));
            }
        }
    }

    let roots: BTreeSet<_> = commits.values().map(|commit| commit.root).collect();
    let mut pending_dims = BTreeSet::new();
    for root in roots {
        if let Some(bytes) = nodes.root.get(&root) {
            let node = RootNode::decode(bytes, root).map_err(|err| {
                fetch_error(format!("fetched root node {root} is invalid: {err}"))
            })?;
            pending_dims.extend(node.entries().iter().map(sekai_storage::RootEntry::hash));
        } else {
            instance.read_root_node(root).await.map_err(|err| {
                fetch_error(format!(
                    "fetched commit tree is missing root node {root}: {err}"
                ))
            })?;
        }
    }

    let mut pending_regions = BTreeSet::new();
    let mut local_dims = Vec::new();
    for hash in pending_dims {
        if let Some(bytes) = nodes.dim.get(&hash) {
            let node = DimNode::decode(bytes, hash)
                .map_err(|err| fetch_error(format!("fetched dim node {hash} is invalid: {err}")))?;
            pending_regions.extend(node.entries().iter().map(sekai_storage::DimEntry::hash));
        } else {
            local_dims.push(hash);
        }
    }
    if !local_dims.is_empty() {
        instance.read_dim_nodes(&local_dims).await.map_err(|err| {
            fetch_error(format!("fetched commit tree is missing dim node: {err}"))
        })?;
    }

    let mut blobs: BTreeSet<ChunkHash> = BTreeSet::new();
    let mut local_regions = Vec::new();
    for hash in pending_regions {
        if let Some(bytes) = nodes.region.get(&hash) {
            let node = RegionNode::decode(bytes, hash).map_err(|err| {
                fetch_error(format!("fetched region node {hash} is invalid: {err}"))
            })?;
            blobs.extend(node.entries().iter().map(|entry| entry.hash));
        } else {
            local_regions.push(hash);
        }
    }
    if !local_regions.is_empty() {
        instance
            .read_region_nodes(&local_regions)
            .await
            .map_err(|err| {
                fetch_error(format!("fetched commit tree is missing region node: {err}"))
            })?;
    }

    let to_check: Vec<ChunkHash> = blobs
        .into_iter()
        .filter(|hash| !received_blobs.contains(hash))
        .collect();
    if !to_check.is_empty() {
        let present = instance.blobs_exist(&to_check).await?;
        if let Some((blob, _)) = to_check.iter().zip(present).find(|(_, exists)| !exists) {
            return Err(fetch_error(format!(
                "fetched commit tree references missing blob {blob}"
            )));
        }
    }
    Ok(())
}

/// Order received commits parents-first for detached insertion.
///
/// Kahn's algorithm with a sorted ready frontier keeps the order
/// deterministic in O(n log n) over the received commit graph.
fn order_commits(mut pending: BTreeMap<CommitId, Commit>) -> Result<Vec<Commit>, AppError> {
    let mut remaining: BTreeMap<CommitId, usize> = BTreeMap::new();
    let mut children: BTreeMap<CommitId, Vec<CommitId>> = BTreeMap::new();
    for (id, commit) in &pending {
        let parents: BTreeSet<CommitId> = commit
            .parents
            .iter()
            .filter(|parent| pending.contains_key(parent))
            .copied()
            .collect();
        remaining.insert(*id, parents.len());
        for parent in parents {
            children.entry(parent).or_default().push(*id);
        }
    }
    let mut ready: BTreeSet<CommitId> = remaining
        .iter()
        .filter(|(_, count)| **count == 0)
        .map(|(id, _)| *id)
        .collect();
    let mut ordered = Vec::with_capacity(pending.len());
    while let Some(id) = ready.pop_first() {
        let Some(commit) = pending.remove(&id) else {
            continue;
        };
        ordered.push(commit);
        for child in children.get(&id).into_iter().flatten() {
            if let Some(count) = remaining.get_mut(child) {
                *count -= 1;
                if *count == 0 {
                    ready.insert(*child);
                }
            }
        }
    }
    if !pending.is_empty() {
        return Err(fetch_error(String::from("fetched commits contain a cycle")));
    }
    Ok(ordered)
}

/// Check that every wanted commit is now stored.
async fn validate_wants<S: crate::SekaiStore, T: ThreadRunner, B: Clock>(
    instance: &SekaiInstance<S, T, B>,
    wants: &BTreeSet<CommitId>,
) -> Result<(), AppError> {
    for &want in wants {
        if instance.lookup_commit(want).await?.is_none() {
            return Err(fetch_error(format!(
                "fetch response did not include wanted commit {want}"
            )));
        }
    }
    Ok(())
}

/// Resolve the advertised ref a refspec source names.
fn resolve_source<'a>(
    advertised: &'a [RemoteRef],
    source: &RefName,
) -> Result<&'a RemoteRef, AppError> {
    let raw = source.as_str();
    if let Ok(full) = Ref::from_full(raw)
        && let Some(entry) = advertised.iter().find(|entry| entry.name == full)
    {
        return Ok(entry);
    }
    for (prefix, kind) in [
        ("heads/", RefKind::Branch),
        ("tags/", RefKind::Tag),
        ("remotes/", RefKind::Remote),
    ] {
        if let Some(short) = raw.strip_prefix(prefix) {
            let wanted = match kind {
                RefKind::Branch => {
                    Ref::branch(RefName::parse(short).map_err(|err| fetch_error(err.to_string()))?)
                }
                RefKind::Tag => {
                    Ref::tag(RefName::parse(short).map_err(|err| fetch_error(err.to_string()))?)
                }
                RefKind::Remote => {
                    Ref::remote(RefName::parse(short).map_err(|err| fetch_error(err.to_string()))?)
                }
            };
            if let Some(entry) = advertised.iter().find(|entry| entry.name == wanted) {
                return Ok(entry);
            }
            return Err(fetch_error(format!("couldn't find remote ref '{raw}'")));
        }
    }
    let matches: Vec<&RemoteRef> = advertised
        .iter()
        .filter(|entry| entry.name.name.as_str() == raw)
        .collect();
    if matches.is_empty() {
        return Err(fetch_error(format!("couldn't find remote ref '{raw}'")));
    }
    if matches.len() == 1 {
        return Ok(matches[0]);
    }
    let mut listed = String::new();
    for (index, entry) in matches.iter().enumerate() {
        if index > 0 {
            listed.push_str(", ");
        }
        listed.push_str(&entry.name.full_name());
    }
    Err(fetch_error(format!(
        "refname '{raw}' is ambiguous: {listed}"
    )))
}

fn default_destination(remote: &Remote, source: &Ref) -> Result<Ref, AppError> {
    match source.kind {
        RefKind::Branch => {
            let short =
                RefName::parse(&format!("{}/{}", remote.name, source.name)).map_err(|err| {
                    fetch_error(format!("invalid remote-tracking ref for {source}: {err}"))
                })?;
            Ok(Ref::remote(short))
        }
        RefKind::Tag => Ok(Ref::tag(source.name.clone())),
        RefKind::Remote => Err(fetch_error(format!(
            "cannot map advertised remote ref {source}"
        ))),
    }
}

fn select_refs(
    advertised: &[RemoteRef],
    remote: &Remote,
    options: &FetchOptions,
) -> Result<Vec<RefBinding>, AppError> {
    let mut bindings = Vec::new();
    if options.refspecs.is_empty() {
        for entry in advertised {
            if entry.name.kind == RefKind::Tag && options.no_tags {
                continue;
            }
            if entry.name.kind == RefKind::Remote {
                continue;
            }
            bindings.push(RefBinding {
                destination: default_destination(remote, &entry.name)?,
                source: entry.name.clone(),
                target: entry.commit,
                force: false,
            });
        }
        return dedup_bindings(bindings);
    }

    for spec in &options.refspecs {
        let entry = resolve_source(advertised, spec.source())?;
        let destination = match spec.destination() {
            Some(destination) => destination.clone(),
            None => default_destination(remote, &entry.name)?,
        };
        bindings.push(RefBinding {
            source: entry.name.clone(),
            target: entry.commit,
            destination,
            force: spec.force(),
        });
    }
    if options.tags {
        for entry in advertised {
            if entry.name.kind != RefKind::Tag {
                continue;
            }
            let destination = Ref::tag(entry.name.name.clone());
            if bindings
                .iter()
                .any(|binding| binding.destination == destination)
            {
                continue;
            }
            bindings.push(RefBinding {
                source: entry.name.clone(),
                target: entry.commit,
                destination,
                force: false,
            });
        }
    }
    dedup_bindings(bindings)
}

fn dedup_bindings(bindings: Vec<RefBinding>) -> Result<Vec<RefBinding>, AppError> {
    let mut seen: BTreeMap<Ref, (CommitId, usize)> = BTreeMap::new();
    let mut out: Vec<RefBinding> = Vec::with_capacity(bindings.len());
    for binding in bindings {
        if let Some(&(target, index)) = seen.get(&binding.destination) {
            if target != binding.target {
                return Err(fetch_error(format!(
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

async fn plan_prune<S: crate::SekaiStore, T: ThreadRunner, B: Clock>(
    instance: &SekaiInstance<S, T, B>,
    remote: &Remote,
    advertised: &[RemoteRef],
    bindings: &[RefBinding],
    options: &FetchOptions,
) -> Result<Vec<FetchPrune>, AppError> {
    if !options.prune {
        return Ok(Vec::new());
    }
    let prefix = format!("{}/", remote.name);
    let advertised_branches: BTreeSet<&str> = advertised
        .iter()
        .filter(|entry| entry.name.kind == RefKind::Branch)
        .map(|entry| entry.name.name.as_str())
        .collect();
    let selected_destinations: BTreeSet<&Ref> = bindings
        .iter()
        .map(|binding| &binding.destination)
        .collect();
    let mut stale = Vec::new();
    for record in instance
        .list_remote_refs()
        .await
        .map_err(|err| fetch_error(format!("failed to list remote-tracking refs: {err}")))?
    {
        if let Some(branch) = record.name.name.as_str().strip_prefix(&prefix)
            && !advertised_branches.contains(branch)
            && !selected_destinations.contains(&record.name)
        {
            stale.push(FetchPrune {
                name: record.name,
                commit: record.commit,
            });
        }
    }
    Ok(stale)
}

async fn plan_ref_updates<S: crate::SekaiStore, T: ThreadRunner, B: Clock>(
    instance: &SekaiInstance<S, T, B>,
    bindings: &[RefBinding],
    options: &FetchOptions,
) -> Result<Vec<FetchChange>, AppError> {
    let mut changes = Vec::with_capacity(bindings.len());
    for binding in bindings {
        let old = instance
            .lookup_ref(&binding.destination)
            .await?
            .map(|record| record.commit);
        if old == Some(binding.target) {
            changes.push(FetchChange {
                source: binding.source.clone(),
                destination: binding.destination.clone(),
                old,
                new: binding.target,
            });
            continue;
        }
        let force = options.force || binding.force;
        if let Some(old_commit) = old
            && !force
        {
            match binding.destination.kind {
                RefKind::Tag => {
                    return Err(fetch_error(format!(
                        "refusing to clobber existing tag '{}'; use --force to replace it",
                        binding.destination.name
                    )));
                }
                RefKind::Branch | RefKind::Remote => {
                    let target_known = instance.lookup_commit(binding.target).await?.is_some();
                    if target_known {
                        let fast_forward = is_ancestor(instance, old_commit, binding.target)
                            .await
                            .map_err(|err| {
                                fetch_error(format!(
                                    "failed to check update of {}: {err}",
                                    binding.destination
                                ))
                            })?;
                        if !fast_forward {
                            return Err(fetch_error(format!(
                                "non-fast-forward update to {}: {} is not an ancestor of {}; use --force",
                                binding.destination, old_commit, binding.target
                            )));
                        }
                    } else if options.dry_run {
                        return Err(fetch_error(format!(
                            "cannot verify fast-forward update to {} in --dry-run: target commit {} is not stored locally",
                            binding.destination, binding.target
                        )));
                    } else {
                        return Err(fetch_error(format!(
                            "non-fast-forward update to {}: target commit {} is missing",
                            binding.destination, binding.target
                        )));
                    }
                }
            }
        }
        changes.push(FetchChange {
            source: binding.source.clone(),
            destination: binding.destination.clone(),
            old,
            new: binding.target,
        });
    }
    Ok(changes)
}

/// Whether `ancestor` is `descendant` or one of its first-parent ancestors.
///
/// The history model is linear, so a multi-parent commit is reported as an
/// unsupported error instead of reaching the panicking graph walk.
pub(crate) async fn is_ancestor<S: crate::SekaiStore, T: ThreadRunner, B: Clock>(
    instance: &SekaiInstance<S, T, B>,
    ancestor: CommitId,
    descendant: CommitId,
) -> Result<bool, AppError> {
    let mut current = descendant;
    loop {
        if current == ancestor {
            return Ok(true);
        }
        let Some(commit) = instance.lookup_commit(current).await? else {
            return Err(fetch_error(format!("unknown commit: {current}")));
        };
        if commit.parents.len() > 1 {
            return Err(fetch_error(format!(
                "commit {} has multiple parents; merge commits are not supported",
                commit.id
            )));
        }
        let Some(parent) = commit.parents.first().copied() else {
            return Ok(false);
        };
        current = parent;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use sekai_util::{RemoteName, RepoAddress, RootHash};

    fn remote() -> Remote {
        Remote::new(
            RemoteName::parse("origin").unwrap(),
            RepoAddress::parse("foo/bar").unwrap(),
            String::from("https://example.com"),
        )
    }

    fn advertised(names: &[(&str, u8)]) -> Vec<RemoteRef> {
        names
            .iter()
            .map(|(name, byte)| RemoteRef {
                name: Ref::from_full(name).unwrap(),
                commit: CommitId([*byte; 32]),
                active: false,
            })
            .collect()
    }

    fn options(refspecs: &[&str]) -> FetchOptions {
        FetchOptions {
            refspecs: refspecs
                .iter()
                .map(|raw| FetchRefspec::from_str(raw).unwrap())
                .collect(),
            ..FetchOptions::default()
        }
    }

    #[test]
    fn default_selection_maps_branches_and_tags() {
        let advertised = advertised(&[
            ("refs/heads/main", 1),
            ("refs/heads/feature/nightly", 2),
            ("refs/tags/v1", 3),
        ]);
        let selected = select_refs(&advertised, &remote(), &FetchOptions::default()).unwrap();
        let mapped: Vec<(String, String)> = selected
            .iter()
            .map(|binding| (binding.destination.full_name(), binding.source.full_name()))
            .collect();
        assert_eq!(
            mapped,
            [
                (
                    String::from("refs/remotes/origin/main"),
                    String::from("refs/heads/main")
                ),
                (
                    String::from("refs/remotes/origin/feature/nightly"),
                    String::from("refs/heads/feature/nightly")
                ),
                (String::from("refs/tags/v1"), String::from("refs/tags/v1")),
            ]
        );
        let no_tags = select_refs(
            &advertised,
            &remote(),
            &FetchOptions {
                no_tags: true,
                ..FetchOptions::default()
            },
        )
        .unwrap();
        assert!(
            no_tags
                .iter()
                .all(|binding| binding.destination.kind != RefKind::Tag)
        );
    }

    #[test]
    fn explicit_refspec_selects_source_and_destination() {
        let advertised = advertised(&[("refs/heads/main", 1), ("refs/heads/dev", 2)]);
        let selected = select_refs(
            &advertised,
            &remote(),
            &options(&["+dev:refs/remotes/origin/nightly"]),
        )
        .unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].source.full_name(), "refs/heads/dev");
        assert_eq!(
            selected[0].destination.full_name(),
            "refs/remotes/origin/nightly"
        );
        assert!(selected[0].force);

        let err = select_refs(&advertised, &remote(), &options(&["missing"]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("couldn't find remote ref"), "{err}");

        for raw in ["main:main", "main:refs/heads/main", "main:refs/tags/v1"] {
            assert!(
                FetchRefspec::from_str(raw).is_err(),
                "{raw} must be refused"
            );
        }
    }

    #[test]
    fn orders_received_commits_parents_before_children() {
        let root_hash = RootHash::new([9; 32]);
        let root = Commit::new(CommitId([1; 32]), 1, vec![], root_hash);
        let child = Commit::new(CommitId([2; 32]), 2, vec![root.id], root_hash);
        let mut pending = BTreeMap::new();
        pending.insert(child.id, child);
        pending.insert(root.id, root);
        let ordered = order_commits(pending).unwrap();
        assert_eq!(ordered[0].id, CommitId([1; 32]));
        assert_eq!(ordered[1].id, CommitId([2; 32]));
    }

    #[test]
    fn rejects_cyclic_received_commits() {
        let root_hash = RootHash::new([9; 32]);
        let a = CommitId([1; 32]);
        let b = CommitId([2; 32]);
        let mut pending = BTreeMap::new();
        pending.insert(a, Commit::new(a, 1, vec![b], root_hash));
        pending.insert(b, Commit::new(b, 2, vec![a], root_hash));
        let err = order_commits(pending).unwrap_err().to_string();
        assert!(err.contains("cycle"), "{err}");
    }

    #[test]
    fn ambiguous_short_source_is_rejected() {
        let refs = advertised(&[("refs/heads/main", 1), ("refs/tags/main", 2)]);
        let err = select_refs(&refs, &remote(), &options(&["main"]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("ambiguous"), "{err}");
        assert!(err.contains("refs/heads/main"), "{err}");
        assert!(err.contains("refs/tags/main"), "{err}");

        let tag_only = advertised(&[("refs/tags/v1", 3)]);
        let selected = select_refs(&tag_only, &remote(), &options(&["v1"])).unwrap();
        assert_eq!(selected[0].source.full_name(), "refs/tags/v1");
        let qualified = select_refs(&refs, &remote(), &options(&["heads/main"])).unwrap();
        assert_eq!(qualified[0].source.full_name(), "refs/heads/main");
    }

    #[test]
    fn duplicate_destination_refspecs_merge_force() {
        let advertised = advertised(&[("refs/heads/main", 1)]);
        for refspecs in [
            ["main:refs/remotes/origin/x", "+main:refs/remotes/origin/x"],
            ["+main:refs/remotes/origin/x", "main:refs/remotes/origin/x"],
        ] {
            let selected = select_refs(&advertised, &remote(), &options(&refspecs)).unwrap();
            assert_eq!(selected.len(), 1);
            assert!(selected[0].force);
        }
    }
}
