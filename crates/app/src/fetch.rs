//! Fetch orchestration over the [`RemoteClient`] boundary.
//!
//! The CLI resolves which registered remotes to fetch and constructs the
//! concrete client; this module owns ref selection, object receive and
//! verification, and the two-phase ref update plan.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::str::FromStr;

use sekai_platform::{thread::ThreadRunner, time::Clock};
use sekai_remote_client::{RemoteClient, RemoteObject, RemoteRef};
use sekai_storage::{DimNode, RegionNode, Repository as _, RootNode, TreeNodes};
use sekai_util::{
    ChunkHash, Commit, CommitId, DimHash, Ref, RefKind, RefName, RegionHash, Remote, RemoteName,
    RootHash,
};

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

fn fetch_error(message: String) -> AppError {
    AppError::Fetch {
        message,
        source: None,
    }
}

fn fetch_error_with_source(
    message: String,
    source: impl core::error::Error + Send + Sync + 'static,
) -> AppError {
    AppError::Fetch {
        message,
        source: Some(Box::new(source)),
    }
}

fn fetch_error_caused_by(source: impl core::error::Error + Send + Sync + 'static) -> AppError {
    let message = source.to_string();
    fetch_error_with_source(message, source)
}

/// Compact `have` set for a fetch: every local ref target (including
/// remote-tracking positions), every graph tip, and then their ancestors.
/// The leading refs and tips cover local history when the server knows them,
/// while the ancestors expose shared history under local-only tips the server
/// will reject.
///
/// Order is priority order because transports cap the `have` list: the caller's
/// ref targets come first (most relevant first), then graph tips newest first,
/// then ancestors breadth-first from the tips.
fn have_commits(
    local_commits: &[Commit],
    ref_commits: impl IntoIterator<Item = CommitId>,
) -> Vec<CommitId> {
    let by_id: BTreeMap<CommitId, &Commit> = local_commits
        .iter()
        .map(|commit| (commit.id, commit))
        .collect();
    let mut seen = BTreeSet::new();
    let mut have = Vec::new();
    for commit in ref_commits {
        if seen.insert(commit) {
            have.push(commit);
        }
    }
    let mut parents = BTreeSet::new();
    for commit in local_commits {
        parents.extend(commit.parents.iter().copied());
    }
    let mut tips: Vec<&Commit> = local_commits
        .iter()
        .filter(|commit| !parents.contains(&commit.id))
        .collect();
    tips.sort_unstable_by(|left, right| {
        right
            .created_at_ms
            .cmp(&left.created_at_ms)
            .then_with(|| left.id.cmp(&right.id))
    });
    for commit in tips {
        if seen.insert(commit.id) {
            have.push(commit.id);
        }
    }
    let mut index = 0;
    while index < have.len() {
        let id = have[index];
        index += 1;
        let Some(commit) = by_id.get(&id) else {
            continue;
        };
        let mut parents = commit.parents.clone();
        parents.sort_unstable_by(|left, right| {
            let left_time = by_id.get(left).map_or(0, |commit| commit.created_at_ms);
            let right_time = by_id.get(right).map_or(0, |commit| commit.created_at_ms);
            right_time.cmp(&left_time).then_with(|| left.cmp(right))
        });
        for parent in parents {
            if seen.insert(parent) {
                have.push(parent);
            }
        }
    }
    have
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
            let destinations: BTreeSet<Ref> = bindings
                .iter()
                .map(|binding| binding.destination.clone())
                .collect();
            let tracking_prefix = format!("{}/", remote.name);
            let mut destination_commits = Vec::new();
            let mut tracking_commits = Vec::new();
            let mut other_commits = Vec::new();
            self.store()
                .meta()
                .visit_refs(|record| {
                    let commit = record.commit;
                    if destinations.contains(&record.name) {
                        destination_commits.push(commit);
                    } else if record.name.kind == RefKind::Remote
                        && record.name.name.as_str().starts_with(&tracking_prefix)
                    {
                        tracking_commits.push(commit);
                    } else {
                        other_commits.push(commit);
                    }
                    true
                })
                .await
                .map_err(AppError::Storage)?;
            let ref_commits = destination_commits
                .into_iter()
                .chain(tracking_commits)
                .chain(other_commits);
            let have = have_commits(&local_commits, ref_commits);
            let objects = client.get_commits(&want, &have).await?;
            receive_objects(self, &wants, objects).await?;
        }

        let pruned = plan_prune(self, remote, &advertised, &bindings, options).await?;
        let changes = plan_ref_updates(self, &bindings, options).await?;
        if !options.dry_run {
            for change in &changes {
                if change.old != Some(change.new) {
                    self.update_ref(&change.destination, change.new)
                        .await
                        .map_err(|err| {
                            let message = format!("failed to update {}: {err}", change.destination);
                            fetch_error_with_source(message, err)
                        })?;
                }
            }
            for prune in &pruned {
                self.delete_ref(&prune.name).await.map_err(|err| {
                    let message = format!("failed to prune {}: {err}", prune.name);
                    fetch_error_with_source(message, err)
                })?;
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

/// Decode, verify, and store the received objects needed for `wants`.
///
/// Transport implementations validate individual records before returning
/// them through [`RemoteClient::get_commits`]; this phase checks that the
/// wanted commits are present and that their received tree closure is
/// complete, then persists only objects reachable from those commits.
async fn receive_objects<S: crate::SekaiStore, T: ThreadRunner, B: Clock>(
    instance: &mut SekaiInstance<S, T, B>,
    wants: &BTreeSet<CommitId>,
    objects: Vec<RemoteObject>,
) -> Result<(), AppError> {
    let mut nodes = TreeNodes::default();
    let mut commits: BTreeMap<CommitId, Commit> = BTreeMap::new();
    let mut blobs: BTreeMap<ChunkHash, Vec<u8>> = BTreeMap::new();
    for object in objects {
        match object {
            RemoteObject::Blob { hash, payload } => {
                blobs.insert(hash, payload);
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
    validate_wants(instance, wants, &commits).await?;
    let selected = reachable_commits(instance, wants, commits).await?;
    let closure = validate_closure(instance, &selected, &nodes, &blobs).await?;
    nodes.root.retain(|hash, _| closure.roots.contains(hash));
    nodes.dim.retain(|hash, _| closure.dims.contains(hash));
    nodes
        .region
        .retain(|hash, _| closure.regions.contains(hash));
    let ordered = order_commits(selected)?;

    let mut writes = Vec::with_capacity(closure.blobs.len());
    for hash in closure.blobs {
        if let Some(payload) = blobs.remove(&hash) {
            writes.push((hash, payload));
        }
    }
    instance.put_blobs(writes).await?;
    // Sync even when no blob records arrived: an earlier aborted ingest may
    // have left a referenced blob unsynced in CAS.
    instance.sync_blobs().await.map_err(|err| {
        let message = format!("failed to sync fetched blobs: {err}");
        fetch_error_with_source(message, err)
    })?;
    instance
        .receive_objects(&ordered, &nodes)
        .await
        .map_err(|err| {
            let message = format!("failed to store fetched objects: {err}");
            fetch_error_with_source(message, err)
        })?;
    Ok(())
}

/// Check that every wanted commit is already local or present in `commits`.
async fn validate_wants<S: crate::SekaiStore, T: ThreadRunner, B: Clock>(
    instance: &SekaiInstance<S, T, B>,
    wants: &BTreeSet<CommitId>,
    commits: &BTreeMap<CommitId, Commit>,
) -> Result<(), AppError> {
    for &want in wants {
        if !commits.contains_key(&want) && instance.lookup_commit(want).await?.is_none() {
            return Err(fetch_error(format!(
                "fetch response did not include wanted commit {want}"
            )));
        }
    }
    Ok(())
}

/// Keep received commits reachable from `wants` and verify their parents.
async fn reachable_commits<S: crate::SekaiStore, T: ThreadRunner, B: Clock>(
    instance: &SekaiInstance<S, T, B>,
    wants: &BTreeSet<CommitId>,
    mut commits: BTreeMap<CommitId, Commit>,
) -> Result<BTreeMap<CommitId, Commit>, AppError> {
    let mut selected = BTreeSet::new();
    let mut pending: Vec<CommitId> = wants.iter().copied().collect();
    while let Some(id) = pending.pop() {
        let Some(commit) = commits.get(&id) else {
            continue;
        };
        if !selected.insert(id) {
            continue;
        }
        pending.extend(commit.parents.iter().copied());
    }
    commits.retain(|id, _| selected.contains(id));
    for commit in commits.values() {
        for parent in &commit.parents {
            if !selected.contains(parent) && instance.lookup_commit(*parent).await?.is_none() {
                return Err(fetch_error(format!(
                    "fetched commit {} references missing parent {parent}",
                    commit.id
                )));
            }
        }
    }
    Ok(commits)
}

/// Received nodes and blobs reachable from the verified commits.
struct ValidatedClosure {
    roots: BTreeSet<RootHash>,
    dims: BTreeSet<DimHash>,
    regions: BTreeSet<RegionHash>,
    blobs: BTreeSet<ChunkHash>,
}

/// Verify that every received commit's tree and blob closure is complete,
/// using received objects and the local store together, before any
/// metadata names them.
///
/// Returns the received nodes reachable from `commits` and the blobs their
/// region nodes reference. Locally stored nodes were validated when
/// stored, so a subtree already present locally is only checked for
/// existence and not walked again.
async fn validate_closure<S: crate::SekaiStore, T: ThreadRunner, B: Clock>(
    instance: &SekaiInstance<S, T, B>,
    commits: &BTreeMap<CommitId, Commit>,
    nodes: &TreeNodes,
    received_blobs: &BTreeMap<ChunkHash, Vec<u8>>,
) -> Result<ValidatedClosure, AppError> {
    let mut validated = ValidatedClosure {
        roots: BTreeSet::new(),
        dims: BTreeSet::new(),
        regions: BTreeSet::new(),
        blobs: BTreeSet::new(),
    };

    let roots: BTreeSet<_> = commits.values().map(|commit| commit.root).collect();
    let mut pending_dims = BTreeSet::new();
    for root in roots {
        if let Some(bytes) = nodes.root.get(&root) {
            let node = RootNode::decode(bytes, root).map_err(|err| {
                let message = format!("fetched root node {root} is invalid: {err}");
                fetch_error_with_source(message, err)
            })?;
            validated.roots.insert(root);
            pending_dims.extend(node.entries().iter().map(sekai_storage::RootEntry::hash));
        } else {
            instance.read_root_node(root).await.map_err(|err| {
                let message = format!("fetched commit tree is missing root node {root}: {err}");
                fetch_error_with_source(message, err)
            })?;
        }
    }

    let mut pending_regions = BTreeSet::new();
    let mut local_dims = Vec::new();
    for hash in pending_dims {
        if let Some(bytes) = nodes.dim.get(&hash) {
            let node = DimNode::decode(bytes, hash).map_err(|err| {
                let message = format!("fetched dim node {hash} is invalid: {err}");
                fetch_error_with_source(message, err)
            })?;
            validated.dims.insert(hash);
            pending_regions.extend(node.entries().iter().map(sekai_storage::DimEntry::hash));
        } else {
            local_dims.push(hash);
        }
    }
    if !local_dims.is_empty() {
        instance.read_dim_nodes(&local_dims).await.map_err(|err| {
            let message = format!("fetched commit tree is missing dim node: {err}");
            fetch_error_with_source(message, err)
        })?;
    }

    let mut local_regions = Vec::new();
    for hash in pending_regions {
        if let Some(bytes) = nodes.region.get(&hash) {
            let node = RegionNode::decode(bytes, hash).map_err(|err| {
                let message = format!("fetched region node {hash} is invalid: {err}");
                fetch_error_with_source(message, err)
            })?;
            validated.regions.insert(hash);
            validated
                .blobs
                .extend(node.entries().iter().map(|entry| entry.hash));
        } else {
            local_regions.push(hash);
        }
    }
    if !local_regions.is_empty() {
        instance
            .read_region_nodes(&local_regions)
            .await
            .map_err(|err| {
                let message = format!("fetched commit tree is missing region node: {err}");
                fetch_error_with_source(message, err)
            })?;
    }

    let to_check: Vec<ChunkHash> = validated
        .blobs
        .iter()
        .filter(|hash| !received_blobs.contains_key(hash))
        .copied()
        .collect();
    if !to_check.is_empty() {
        let present = instance.blobs_exist(&to_check).await?;
        if let Some((blob, _)) = to_check.iter().zip(present).find(|(_, exists)| !exists) {
            return Err(fetch_error(format!(
                "fetched commit tree references missing blob {blob}"
            )));
        }
    }
    Ok(validated)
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
                    Ref::branch(RefName::parse(short).map_err(fetch_error_caused_by)?)
                }
                RefKind::Tag => Ref::tag(RefName::parse(short).map_err(fetch_error_caused_by)?),
                RefKind::Remote => {
                    Ref::remote(RefName::parse(short).map_err(fetch_error_caused_by)?)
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
                    let message = format!("invalid remote-tracking ref for {source}: {err}");
                    fetch_error_with_source(message, err)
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

/// Return the branch part of a remote-tracking short name when `remote` is
/// the longest registered remote name matching its prefix.
pub(crate) fn owned_tracking_branch<'a>(
    short: &'a str,
    remote: &RemoteName,
    registered: &[RemoteName],
) -> Option<&'a str> {
    let owner = registered
        .iter()
        .filter(|name| {
            short
                .strip_prefix(name.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
        })
        .max_by_key(|name| name.as_str().len())?;
    if owner != remote {
        return None;
    }
    short
        .strip_prefix(owner.as_str())
        .and_then(|rest| rest.strip_prefix('/'))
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
    let mut registered: Vec<RemoteName> = instance
        .list_remotes()
        .await
        .map_err(|err| {
            let message = format!("failed to list remotes: {err}");
            fetch_error_with_source(message, err)
        })?
        .into_iter()
        .map(|record| record.name)
        .collect();
    if !registered.contains(&remote.name) {
        registered.push(remote.name.clone());
    }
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
    for record in instance.list_remote_refs().await.map_err(|err| {
        let message = format!("failed to list remote-tracking refs: {err}");
        fetch_error_with_source(message, err)
    })? {
        let Some(branch) =
            owned_tracking_branch(record.name.name.as_str(), &remote.name, &registered)
        else {
            continue;
        };
        if !advertised_branches.contains(branch) && !selected_destinations.contains(&record.name) {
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
                                let message = format!(
                                    "failed to check update of {}: {err}",
                                    binding.destination
                                );
                                fetch_error_with_source(message, err)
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

    #[test]
    fn have_prioritizes_ref_targets_tips_and_ancestors() {
        let root_hash = RootHash::new([9; 32]);
        let base = CommitId([1; 32]);
        let middle = CommitId([2; 32]);
        let tip = CommitId([3; 32]);
        let commits = vec![
            Commit::new(base, 1, vec![], root_hash),
            Commit::new(middle, 2, vec![base], root_hash),
            Commit::new(tip, 3, vec![middle], root_hash),
        ];
        assert_eq!(have_commits(&commits, [base]), vec![base, tip, middle]);
        assert_eq!(have_commits(&commits, [middle]), vec![middle, tip, base]);
        assert_eq!(have_commits(&commits, [tip, base]), vec![tip, base, middle]);
    }

    #[test]
    fn slash_remote_names_own_only_the_longest_matching_prefix() {
        let hub = RemoteName::parse("hub").unwrap();
        let nested = RemoteName::parse("hub/main").unwrap();
        let registered = [hub.clone(), nested.clone()];
        assert_eq!(
            owned_tracking_branch("hub/main/feature", &hub, &registered),
            None
        );
        assert_eq!(
            owned_tracking_branch("hub/main/feature", &nested, &registered),
            Some("feature")
        );
        assert_eq!(
            owned_tracking_branch("hub/feature", &hub, &registered),
            Some("feature")
        );
        assert_eq!(
            owned_tracking_branch("hub/main/feature", &hub, core::slice::from_ref(&hub)),
            Some("main/feature")
        );
        assert_eq!(
            owned_tracking_branch("other/feature", &hub, &registered),
            None
        );
    }
}
