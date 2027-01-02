//! Commit-graph read operations: listing, parents, ancestors, history, and
//! reference resolution.
//!
//! Generic over [`MetaStore`], like the tree walks: backends and callers
//! share one implementation of each graph read.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use sekai_util::{Commit, CommitId, Ref, RefName, Revision, RevisionBase, worktree::HeadState};

use crate::meta::{MetaStore, Repository};

/// Failures while reading commit metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitError<M> {
    /// Metadata backend failure.
    Meta(M),
    /// No commit with this ID exists.
    UnknownCommit {
        /// Requested commit ID.
        id: CommitId,
    },
}

impl<M: fmt::Debug> fmt::Display for CommitError<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Meta(_) => write!(f, "commit metadata failed"),
            Self::UnknownCommit { id } => write!(f, "unknown commit: {id}"),
        }
    }
}

/// List all commits in local record order (oldest first).
pub async fn list_commits<M: MetaStore>(meta: &M) -> Result<Vec<Commit>, CommitError<M::Error>> {
    let mut out = Vec::new();
    meta.visit_commits(|commit| {
        out.push(commit.clone());
        true
    })
    .await
    .map_err(CommitError::Meta)?;
    Ok(out)
}

/// The commits a commit continues: its direct parent.
///
/// The history is linear, so the list is empty for a root and holds one
/// parent otherwise. Fails when the commit does not exist: an unknown ID
/// must not read as the root of a history.
pub async fn commit_parents<M: Repository>(
    meta: &M,
    commit: CommitId,
) -> Result<Vec<CommitId>, CommitError<M::Error>> {
    // The record carries the parent, so the commit is read once.
    let record = lookup_record(meta, commit).await?;
    Ok(record.parents)
}

/// Every ancestor of `commit`, nearest first.
///
/// The history is linear, so the walk follows the parent chain from
/// `commit` back to its root. Each commit is reported once; a commit only
/// continues older commits, so the chain is finite by construction.
///
/// TODO: Support merge commits by walking every parent, reporting each
/// ancestor once at its nearest distance (breadth-first).
pub async fn commit_ancestors<M: Repository>(
    meta: &M,
    commit: CommitId,
) -> Result<Vec<CommitId>, CommitError<M::Error>> {
    let mut ancestors = Vec::new();
    let mut next = parent_of(&lookup_record(meta, commit).await?);
    while let Some(id) = next {
        let record = lookup_record(meta, id).await?;
        next = parent_of(&record);
        ancestors.push(id);
    }
    Ok(ancestors)
}

/// Whether `ancestor` is `descendant` or one of its ancestors: whether
/// `descendant`'s history holds it, as Git's merge-base check asks.
///
/// Fails when `descendant` does not exist. The walk stops at the first
/// match, so a recent ancestor costs only the commits above it.
pub async fn is_ancestor<M: Repository>(
    meta: &M,
    ancestor: CommitId,
    descendant: CommitId,
) -> Result<bool, CommitError<M::Error>> {
    let record = lookup_record(meta, descendant).await?;
    if descendant == ancestor {
        return Ok(true);
    }
    let mut next = parent_of(&record);
    while let Some(id) = next {
        if id == ancestor {
            return Ok(true);
        }
        next = parent_of(&lookup_record(meta, id).await?);
    }
    Ok(false)
}

/// The history of `commit` in `git log` order: the commit itself, then
/// its ancestors, newest first.
///
/// The history is linear, so the walk simply follows the parent chain:
/// a parent whose clock reads newer than its child's still follows the
/// child that continues it. Every ancestor must have a record - a
/// missing one is a broken history, not a shorter history.
///
/// TODO: Support merge commits with Git's default revision walk: keep the
/// tip of each line of history and take the newest tip each time, with
/// tips of one creation time in walk order.
pub async fn commit_history<M: Repository>(
    meta: &M,
    commit: CommitId,
) -> Result<Vec<Commit>, CommitError<M::Error>> {
    let mut out = Vec::new();
    let mut next = Some(commit);
    while let Some(id) = next {
        let record = lookup_record(meta, id).await?;
        next = parent_of(&record);
        out.push(record);
    }
    Ok(out)
}

/// The commits `include`'s history holds and `exclude`'s does not, in
/// [`commit_history`]'s order: what `git log <exclude>..<include>`
/// shows.
///
/// The history is linear, so the two histories share exactly their
/// newest common commit and everything older. The walk steps back from
/// both ends in turn and stops at the first commit one side reaches that
/// the other has already passed: only that common commit can be the
/// first, so it is where the range ends. Each side reads at most one
/// commit more than the longer of the two distances to it, and neither
/// side looks at a clock, so a skewed one cannot let an excluded commit
/// through. Unrelated histories are both read to their roots.
///
/// TODO: Support merge commits; the first commit both sides reach is
/// then no longer the only boundary, so the excluded side has to keep
/// marking history the way Git's walk does.
pub async fn commit_range<M: Repository>(
    meta: &M,
    include: CommitId,
    exclude: CommitId,
) -> Result<Vec<Commit>, CommitError<M::Error>> {
    let mut out = Vec::new();
    // Where each commit the include side passed sits in `out`, so a
    // boundary the exclude side finds there cuts `out` back to it.
    let mut included_at = BTreeMap::new();
    let mut excluded = BTreeSet::new();
    let mut next_included = Some(include);
    let mut next_excluded = Some(exclude);

    while next_included.is_some() || next_excluded.is_some() {
        if let Some(id) = next_included {
            if excluded.contains(&id) {
                return Ok(out);
            }
            let record = lookup_record(meta, id).await?;
            next_included = parent_of(&record);
            included_at.insert(id, out.len());
            out.push(record);
        }
        if let Some(id) = next_excluded {
            if let Some(&boundary) = included_at.get(&id) {
                out.truncate(boundary);
                return Ok(out);
            }
            next_excluded = parent_of(&lookup_record(meta, id).await?);
            excluded.insert(id);
        }
    }
    Ok(out)
}

/// The parent `record` continues, or `None` for a root commit.
///
/// TODO: Return every parent once merge commits are supported. Until then
/// [`lookup_record`] rejects a record naming more than one parent.
fn parent_of(record: &Commit) -> Option<CommitId> {
    record.parents.first().copied()
}

/// Read one commit record; a missing record is a broken history.
///
/// The history model is linear: a record naming more than one parent is
/// unsupported data, rejected here before any walk can treat it as a merge.
async fn lookup_record<M: Repository>(
    meta: &M,
    commit: CommitId,
) -> Result<Commit, CommitError<M::Error>> {
    let record = meta
        .lookup_commit(commit)
        .await
        .map_err(CommitError::Meta)?
        .ok_or(CommitError::UnknownCommit { id: commit })?;
    // TODO: Support merge commits; the walks then visit every parent
    // instead of following the single parent link.
    assert!(
        record.parents.len() <= 1,
        "commit {} has multiple parents; merge commits are not supported",
        record.id
    );
    Ok(record)
}

/// Per-commit change statistics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommitStats {
    /// Present chunks whose blob differs from the parent.
    pub fresh_chunks: usize,
    /// Coordinates present at the parent but absent from this commit.
    pub fresh_tombstones: usize,
    /// Distinct new blobs among the fresh chunks.
    pub new_blobs: usize,
    /// Present chunks in the commit's snapshot.
    pub effective_chunks: usize,
}

/// Count fresh and effective chunks for one commit.
///
/// Fresh chunks are the tree diff against the parent; a root commit diffs
/// against the empty snapshot. Subtrees whose hashes match are skipped,
/// not materialized.
pub async fn commit_stats<M: Repository>(
    meta: &M,
    commit: CommitId,
) -> Result<CommitStats, CommitError<M::Error>> {
    let record = lookup_record(meta, commit).await?;
    let base = match parent_of(&record) {
        Some(parent) => Some(lookup_record(meta, parent).await?.root),
        None => None,
    };
    let stats = crate::tree::diff_stats(meta, record.root, base)
        .await
        .map_err(CommitError::Meta)?;
    Ok(CommitStats {
        fresh_chunks: stats.fresh_chunks,
        fresh_tombstones: stats.fresh_tombstones,
        new_blobs: stats.new_blobs,
        effective_chunks: stats.effective_chunks,
    })
}

/// Get the latest commit ID from the store.
pub async fn latest_commit_id<M: MetaStore>(
    meta: &M,
) -> Result<Option<CommitId>, CommitError<M::Error>> {
    let commit = meta.latest_commit().await.map_err(CommitError::Meta)?;
    Ok(commit.map(|c| c.id))
}

/// Failures while resolving a revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError<M> {
    /// Metadata backend failure.
    Meta(M),
    /// No commit with this ID exists.
    UnknownCommit {
        /// Requested commit ID.
        id: CommitId,
    },
    /// No commit matches this abbreviated hex prefix.
    UnknownCommitPrefix {
        /// Requested prefix.
        prefix: String,
    },
    /// More than one commit matches this abbreviated hex prefix.
    AmbiguousCommit {
        /// Requested prefix.
        prefix: String,
        /// Matching commits, in local record order.
        candidates: Vec<CommitId>,
    },
    /// No ref with this name exists.
    UnknownRef {
        /// Requested ref name.
        name: RefName,
    },
    /// More than one ref matches the name.
    AmbiguousRef {
        /// Requested ref name.
        name: RefName,
        /// Matching refs, in lookup order.
        refs: Vec<Ref>,
    },
    /// The revision reads HEAD, whose branch has no commit yet.
    UnbornHead {
        /// Branch HEAD names.
        branch: RefName,
    },
    /// A `~` step goes past a commit's parents.
    UnknownRevision {
        /// Revision as written.
        revision: String,
    },
}

impl<M> From<CommitError<M>> for ResolveError<M> {
    fn from(err: CommitError<M>) -> Self {
        match err {
            CommitError::Meta(err) => Self::Meta(err),
            CommitError::UnknownCommit { id } => Self::UnknownCommit { id },
        }
    }
}

impl<M: fmt::Debug> fmt::Display for ResolveError<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Meta(_) => write!(f, "commit metadata failed"),
            Self::UnknownCommit { id } => write!(f, "unknown commit: {id}"),
            Self::UnknownCommitPrefix { prefix } => write!(f, "unknown commit: {prefix}"),
            Self::AmbiguousCommit { prefix, candidates } => {
                write!(f, "short object ID {prefix} is ambiguous:")?;
                let mut separator = " ";
                for candidate in candidates {
                    write!(f, "{separator}{candidate}")?;
                    separator = ", ";
                }
                Ok(())
            }
            Self::UnknownRef { name } => write!(f, "unknown ref: {name}"),
            Self::AmbiguousRef { name, refs } => {
                write!(f, "refname '{name}' is ambiguous:")?;
                let mut separator = " ";
                for matched in refs {
                    write!(f, "{separator}{matched}")?;
                    separator = ", ";
                }
                Ok(())
            }
            Self::UnbornHead { branch } => write!(
                f,
                "your current branch '{branch}' does not have any commits yet"
            ),
            Self::UnknownRevision { revision } => write!(f, "unknown revision: {revision}"),
        }
    }
}

/// Resolve `revision` to a commit.
///
/// `HEAD` is the commit of the opened worktree's HEAD. A full commit ID
/// must name a recorded commit. A short commit ID is resolved as Git does:
/// refs spelled with the same hex digits take precedence, then a prefix
/// that matches exactly one stored commit resolves to it, and a prefix
/// matching several commits is an `AmbiguousCommit`; fewer than 4 hex
/// digits are never a short commit ID. A name is looked up as Git's
/// gitrevisions rules do: as a full refname (`refs/tags/v1`), under
/// `refs/` (`heads/main`), then as a tag, a branch, and a remote-tracking
/// ref (`origin/main`). A name more than one of them matches is an
/// `AmbiguousRef`; Git warns and takes the first (deviation), but a
/// backup tool does not guess which snapshot is meant. An unborn branch
/// has no ref and is unknown. A `~<n>` step then follows the parent `n`
/// times; a step past a root commit is an `UnknownRevision`.
pub async fn resolve_revision<M: MetaStore>(
    meta: &M,
    revision: &Revision,
) -> Result<CommitId, ResolveError<M::Error>> {
    let mut commit = match revision.base() {
        RevisionBase::Head => head_commit(meta).await?,
        RevisionBase::Commit(id) => known_commit(meta, *id).await?,
        RevisionBase::ShortCommit(prefix) => short_commit(meta, prefix).await?,
        RevisionBase::Name(name) => named_commit(meta, name.clone()).await?,
    };
    for _ in 0..revision.ancestor() {
        let record = lookup_record(meta, commit).await?;
        commit = parent_of(&record).ok_or_else(|| ResolveError::UnknownRevision {
            revision: String::from(revision.as_str()),
        })?;
    }
    Ok(commit)
}

async fn head_commit<M: MetaStore>(meta: &M) -> Result<CommitId, ResolveError<M::Error>> {
    match crate::refs::head_state(meta)
        .await
        .map_err(ResolveError::Meta)?
    {
        HeadState::Attached { commit, .. } | HeadState::Detached { commit } => Ok(commit),
        HeadState::Unborn { branch } => Err(ResolveError::UnbornHead { branch }),
    }
}

async fn known_commit<M: MetaStore>(
    meta: &M,
    id: CommitId,
) -> Result<CommitId, ResolveError<M::Error>> {
    meta.lookup_commit(id)
        .await
        .map_err(ResolveError::Meta)?
        .map(|commit| commit.id)
        .ok_or(ResolveError::UnknownCommit { id })
}

/// Resolve an abbreviated commit ID. A ref spelled with the same digits
/// shadows the prefix, matching Git's resolution order (Git also warns
/// about the ambiguity; sekai resolves the ref silently).
async fn short_commit<M: MetaStore>(
    meta: &M,
    prefix: &str,
) -> Result<CommitId, ResolveError<M::Error>> {
    if let Ok(name) = RefName::parse(prefix) {
        match named_commit(meta, name).await {
            Ok(commit) => return Ok(commit),
            Err(ResolveError::UnknownRef { .. }) => {}
            Err(other) => return Err(other),
        }
    }
    let mut candidates = Vec::new();
    meta.visit_commits(|commit| {
        if commit.id.has_hex_prefix(prefix.as_bytes()) {
            candidates.push(commit.id);
        }
        true
    })
    .await
    .map_err(ResolveError::Meta)?;
    match candidates.as_slice() {
        [] => Err(ResolveError::UnknownCommitPrefix {
            prefix: String::from(prefix),
        }),
        [id] => Ok(*id),
        _ => Err(ResolveError::AmbiguousCommit {
            prefix: String::from(prefix),
            candidates,
        }),
    }
}

async fn named_commit<M: MetaStore>(
    meta: &M,
    name: RefName,
) -> Result<CommitId, ResolveError<M::Error>> {
    let mut matched = Vec::new();
    for candidate in ref_candidates(&name) {
        if let Some(record) = meta
            .lookup_ref(&candidate)
            .await
            .map_err(ResolveError::Meta)?
        {
            matched.push(record);
        }
    }
    match matched.as_slice() {
        [] => Err(ResolveError::UnknownRef { name }),
        [record] => Ok(record.commit),
        _ => Err(ResolveError::AmbiguousRef {
            name,
            refs: matched.into_iter().map(|record| record.name).collect(),
        }),
    }
}

/// Refs `name` may mean, in gitrevisions order. Git's last rule,
/// `refs/remotes/<name>/HEAD`, has no counterpart: sekai keeps no remote
/// HEAD. The candidates are distinct refs, so no ref matches twice.
fn ref_candidates(name: &RefName) -> impl Iterator<Item = Ref> {
    let raw = name.as_str();
    let full = Ref::from_full(raw).ok();
    let under_refs = Ref::from_full(&alloc::format!("refs/{raw}")).ok();
    full.into_iter().chain(under_refs).chain([
        Ref::tag(name.clone()),
        Ref::branch(name.clone()),
        Ref::remote(name.clone()),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{MemMeta, block_on};
    use alloc::string::ToString;
    use sekai_util::{CommitEntry, worktree::Head};

    #[test]
    fn lists_in_local_sequence_order() {
        let mut meta = MemMeta::default();
        let first = block_on(meta.create_commit(300, &[])).unwrap();
        let second = block_on(meta.create_commit(100, &[])).unwrap();
        let listed = block_on(list_commits(&meta)).unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].id, first);
        assert_eq!(listed[1].id, second);
    }

    fn revision(text: &str) -> Revision {
        Revision::parse(text).unwrap()
    }

    /// `root <- middle <- tip`, with `main` on `tip`.
    fn linear_history() -> (MemMeta, [CommitId; 3]) {
        let mut meta = MemMeta::default();
        let root = block_on(meta.create_commit(100, &[])).unwrap();
        let middle = block_on(meta.create_commit(200, &[root])).unwrap();
        let tip = block_on(meta.create_commit(300, &[middle])).unwrap();
        let main = RefName::parse("main").unwrap();
        block_on(meta.create_ref(&Ref::branch(main.clone()), tip)).unwrap();
        meta.with_head(Head::Branch(main));
        (meta, [root, middle, tip])
    }

    #[test]
    fn revisions_walk_first_parents_from_head_ids_and_names() {
        let (meta, [root, middle, tip]) = linear_history();
        for (text, commit) in [
            ("HEAD", tip),
            ("@", tip),
            ("HEAD~", middle),
            ("@~1", middle),
            ("HEAD~2", root),
            ("main", tip),
            ("main~2", root),
            ("HEAD~0", tip),
        ] {
            assert_eq!(
                block_on(resolve_revision(&meta, &revision(text))),
                Ok(commit),
                "{text}"
            );
        }
        let middle_hex = middle.to_string();
        assert_eq!(
            block_on(resolve_revision(&meta, &revision(&middle_hex))),
            Ok(middle)
        );
        assert_eq!(
            block_on(resolve_revision(
                &meta,
                &revision(&alloc::format!("{middle_hex}~"))
            )),
            Ok(root)
        );
    }

    #[test]
    fn short_commit_ids_resolve_by_unique_prefix() {
        let (meta, [root, middle, tip]) = linear_history();
        for (text, commit) in [
            (String::from(&middle.hex_string()[..7]), middle),
            (middle.hex_string()[..7].to_ascii_uppercase(), middle),
            (alloc::format!("{}~", &middle.hex_string()[..7]), root),
            (String::from(&tip.hex_string()[..12]), tip),
        ] {
            assert_eq!(
                block_on(resolve_revision(&meta, &revision(&text))),
                Ok(commit),
                "{text}"
            );
        }
        let empty = MemMeta::default();
        assert_eq!(
            block_on(resolve_revision(&empty, &revision("ffff"))),
            Err(ResolveError::UnknownCommitPrefix {
                prefix: String::from("ffff")
            })
        );
        // Below Git's minimum abbreviation length, hex digits are only a
        // ref name.
        let too_short = &root.hex_string()[..3];
        assert!(matches!(
            block_on(resolve_revision(&meta, &revision(too_short))),
            Err(ResolveError::UnknownRef { .. })
        ));
    }

    #[test]
    fn an_ambiguous_short_commit_id_lists_candidates() {
        let mut meta = MemMeta::default();
        let mut first = [0u8; 32];
        first[..4].copy_from_slice(&[0x12, 0x34, 0x56, 0x78]);
        let mut second = first;
        second[3] = 0x79;
        let (first, second) = (CommitId(first), CommitId(second));
        meta.insert_commit_with_id(first);
        meta.insert_commit_with_id(second);

        let err = block_on(resolve_revision(&meta, &revision("1234"))).unwrap_err();
        assert_eq!(
            err,
            ResolveError::AmbiguousCommit {
                prefix: String::from("1234"),
                candidates: alloc::vec![first, second],
            }
        );
        assert_eq!(
            err.to_string(),
            alloc::format!("short object ID 1234 is ambiguous: {first}, {second}")
        );
        assert!(matches!(
            block_on(resolve_revision(&meta, &revision("1234567"))),
            Err(ResolveError::AmbiguousCommit { .. })
        ));
        assert_eq!(
            block_on(resolve_revision(&meta, &revision("12345678"))),
            Ok(first)
        );
        assert_eq!(
            block_on(resolve_revision(&meta, &revision("12345679"))),
            Ok(second)
        );
    }

    #[test]
    fn a_ref_shadows_a_short_commit_id_of_the_same_spelling() {
        let (mut meta, [root, _middle, tip]) = linear_history();
        let short = String::from(&root.hex_string()[..7]);
        let name = RefName::parse(&short).unwrap();
        block_on(meta.create_ref(&Ref::branch(name), tip)).unwrap();

        assert_eq!(
            block_on(resolve_revision(&meta, &revision(&short))),
            Ok(tip)
        );
        assert_eq!(
            block_on(resolve_revision(&meta, &revision(&root.hex_string()))),
            Ok(root)
        );
    }

    #[test]
    fn revisions_resolve_remote_tracking_refs() {
        let (mut meta, [root, ..]) = linear_history();
        let remote = Ref::remote(RefName::parse("origin/main").unwrap());
        block_on(meta.create_ref(&remote, root)).unwrap();

        assert_eq!(
            block_on(resolve_revision(&meta, &revision("origin/main"))),
            Ok(root)
        );
        assert_eq!(
            block_on(resolve_revision(&meta, &revision("origin/main~1"))),
            Err(ResolveError::UnknownRevision {
                revision: "origin/main~1".into()
            })
        );
    }

    #[test]
    fn revisions_resolve_tags_and_qualified_names() {
        let (mut meta, [root, middle, tip]) = linear_history();
        block_on(meta.create_ref(&Ref::tag(RefName::parse("v1").unwrap()), root)).unwrap();
        let remote = Ref::remote(RefName::parse("origin/main").unwrap());
        block_on(meta.create_ref(&remote, middle)).unwrap();

        for (text, commit) in [
            ("v1", root),
            ("v1~0", root),
            ("tags/v1", root),
            ("refs/tags/v1", root),
            ("heads/main", tip),
            ("refs/heads/main~1", middle),
            ("remotes/origin/main", middle),
            ("refs/remotes/origin/main", middle),
        ] {
            assert_eq!(
                block_on(resolve_revision(&meta, &revision(text))),
                Ok(commit),
                "{text}"
            );
        }
        for text in ["heads/v1", "tags/main", "refs/heads/origin/main"] {
            assert!(
                matches!(
                    block_on(resolve_revision(&meta, &revision(text))),
                    Err(ResolveError::UnknownRef { .. })
                ),
                "{text}"
            );
        }
    }

    #[test]
    fn a_name_two_refs_match_is_ambiguous() {
        let (mut meta, [root, middle, tip]) = linear_history();
        let name = RefName::parse("main").unwrap();
        block_on(meta.create_ref(&Ref::tag(name.clone()), root)).unwrap();
        let err = block_on(resolve_revision(&meta, &revision("main~1"))).unwrap_err();
        assert_eq!(
            err,
            ResolveError::AmbiguousRef {
                name: name.clone(),
                refs: alloc::vec![Ref::tag(name.clone()), Ref::branch(name)],
            }
        );
        assert_eq!(
            err.to_string(),
            "refname 'main' is ambiguous: refs/tags/main, refs/heads/main"
        );
        assert_eq!(
            block_on(resolve_revision(&meta, &revision("heads/main~1"))),
            Ok(middle)
        );
        assert_eq!(
            block_on(resolve_revision(&meta, &revision("tags/main"))),
            Ok(root)
        );

        // A branch no longer shadows a remote-tracking ref of its name.
        let origin = RefName::parse("origin/main").unwrap();
        block_on(meta.create_ref(&Ref::remote(origin.clone()), root)).unwrap();
        block_on(meta.create_ref(&Ref::branch(origin.clone()), tip)).unwrap();
        assert_eq!(
            block_on(resolve_revision(&meta, &revision("origin/main"))),
            Err(ResolveError::AmbiguousRef {
                name: origin.clone(),
                refs: alloc::vec![Ref::branch(origin.clone()), Ref::remote(origin)],
            })
        );
        assert_eq!(
            block_on(resolve_revision(&meta, &revision("remotes/origin/main"))),
            Ok(root)
        );

        // A full refname is one more rule, so a branch spelled like one is
        // ambiguous with the ref it spells.
        let spelled = RefName::parse("refs/tags/main").unwrap();
        block_on(meta.create_ref(&Ref::branch(spelled.clone()), tip)).unwrap();
        assert!(matches!(
            block_on(resolve_revision(&meta, &revision("refs/tags/main"))),
            Err(ResolveError::AmbiguousRef { ref refs, .. })
                if *refs == [Ref::tag(RefName::parse("main").unwrap()), Ref::branch(spelled)]
        ));
    }

    #[test]
    fn a_step_past_the_root_is_an_unknown_revision() {
        let (meta, _) = linear_history();
        let err = block_on(resolve_revision(&meta, &revision("HEAD~3"))).unwrap_err();
        assert_eq!(
            err,
            ResolveError::UnknownRevision {
                revision: "HEAD~3".into()
            }
        );
        assert_eq!(err.to_string(), "unknown revision: HEAD~3");
    }

    #[test]
    fn head_needs_a_worktree_and_a_born_branch() {
        let mut meta = MemMeta::default();
        assert_eq!(
            block_on(resolve_revision(&meta, &revision("HEAD"))),
            Err(ResolveError::Meta(
                crate::testing::MemError::UnknownWorktree
            ))
        );
        meta.with_head(Head::Branch(RefName::parse("main").unwrap()));
        let err = block_on(resolve_revision(&meta, &revision("@~1"))).unwrap_err();
        assert_eq!(
            err,
            ResolveError::UnbornHead {
                branch: RefName::parse("main").unwrap()
            }
        );
        assert_eq!(
            err.to_string(),
            "your current branch 'main' does not have any commits yet"
        );
    }

    #[test]
    fn revision_bases_report_what_is_missing() {
        let (meta, _) = linear_history();
        let unknown = "f".repeat(64);
        assert_eq!(
            block_on(resolve_revision(&meta, &revision(&unknown))),
            Err(ResolveError::UnknownCommit {
                id: CommitId::from_hex(unknown.as_bytes()).unwrap()
            })
        );
        assert_eq!(
            block_on(resolve_revision(&meta, &revision("other~1"))),
            Err(ResolveError::UnknownRef {
                name: RefName::parse("other").unwrap()
            })
        );
    }

    #[test]
    fn an_unborn_branch_is_unknown_by_name() {
        let mut meta = MemMeta::default();
        meta.with_head(Head::Branch(RefName::parse("main").unwrap()));
        assert_eq!(
            block_on(resolve_revision(&meta, &revision("main"))),
            Err(ResolveError::UnknownRef {
                name: RefName::parse("main").unwrap()
            })
        );
    }

    #[test]
    fn counts_fresh_and_effective_rows() {
        use sekai_util::{ChunkHash, Dimension, RegionKind, chunk_coord::ChunkCoord};
        let mut meta = MemMeta::default();
        meta.with_head(Head::Branch(RefName::parse("main").unwrap()));
        let over = Dimension::OVERWORLD;
        let region = RegionKind::Region;
        let first = block_on(meta.apply_commit_incremental(
            100,
            &[],
            &[
                CommitEntry::new(
                    ChunkCoord::new(over, region, 0, 0),
                    Some(ChunkHash::new([1; 32])),
                ),
                CommitEntry::new(
                    ChunkCoord::new(over, region, 1, 0),
                    Some(ChunkHash::new([1; 32])),
                ),
            ],
        ))
        .unwrap()
        .id;
        let second = block_on(meta.apply_commit_incremental(
            200,
            &[first],
            &[
                CommitEntry::new(
                    ChunkCoord::new(over, region, 0, 0),
                    Some(ChunkHash::new([2; 32])),
                ),
                CommitEntry::new(ChunkCoord::new(over, region, 1, 0), None),
            ],
        ))
        .unwrap()
        .id;

        assert_eq!(
            block_on(commit_stats(&meta, first)).unwrap(),
            CommitStats {
                fresh_chunks: 2,
                fresh_tombstones: 0,
                new_blobs: 1,
                effective_chunks: 2,
            }
        );
        assert_eq!(
            block_on(commit_stats(&meta, second)).unwrap(),
            CommitStats {
                fresh_chunks: 1,
                fresh_tombstones: 1,
                new_blobs: 1,
                effective_chunks: 1,
            }
        );
    }

    #[test]
    fn counts_vanished_regions_and_dimensions() {
        use sekai_util::{ChunkHash, Dimension, RegionKind, chunk_coord::ChunkCoord};
        let mut meta = MemMeta::default();
        meta.with_head(Head::Branch(RefName::parse("main").unwrap()));
        let over = Dimension::OVERWORLD;
        let nether = Dimension::NETHER;
        let region = RegionKind::Region;
        let entry = |dim, x, blob: Option<[u8; 32]>| {
            CommitEntry::new(ChunkCoord::new(dim, region, x, 0), blob.map(ChunkHash::new))
        };
        // Two overworld regions share one node by content, and the nether
        // starts its own dimension.
        let first = block_on(meta.apply_commit_incremental(
            100,
            &[],
            &[
                entry(over, 0, Some([1; 32])),
                entry(over, 1, Some([2; 32])),
                entry(over, 32, Some([3; 32])),
                entry(over, 64, Some([1; 32])),
                entry(over, 65, Some([2; 32])),
                entry(nether, 0, Some([4; 32])),
            ],
        ))
        .unwrap()
        .id;
        // Change one region, drop another whole; the shared node and the
        // nether stay untouched.
        let second = block_on(meta.apply_commit_incremental(
            200,
            &[first],
            &[entry(over, 0, Some([5; 32])), entry(over, 32, None)],
        ))
        .unwrap()
        .id;
        // Drop the nether's last chunk: the whole dimension vanishes.
        let third =
            block_on(meta.apply_commit_incremental(300, &[second], &[entry(nether, 0, None)]))
                .unwrap()
                .id;

        assert_eq!(
            block_on(commit_stats(&meta, first)).unwrap(),
            CommitStats {
                fresh_chunks: 6,
                fresh_tombstones: 0,
                new_blobs: 4,
                effective_chunks: 6,
            }
        );
        assert_eq!(
            block_on(commit_stats(&meta, second)).unwrap(),
            CommitStats {
                fresh_chunks: 1,
                fresh_tombstones: 1,
                new_blobs: 1,
                effective_chunks: 5,
            }
        );
        assert_eq!(
            block_on(commit_stats(&meta, third)).unwrap(),
            CommitStats {
                fresh_chunks: 0,
                fresh_tombstones: 1,
                new_blobs: 0,
                effective_chunks: 4,
            }
        );
    }

    #[test]
    fn walks_the_history_back_to_the_root() {
        let mut meta = MemMeta::default();
        let root = block_on(meta.create_commit(100, &[])).unwrap();
        let second = block_on(meta.create_commit(200, &[root])).unwrap();
        let third = block_on(meta.create_commit(300, &[second])).unwrap();

        assert_eq!(
            block_on(commit_ancestors(&meta, third)).unwrap(),
            [second, root]
        );
        assert_eq!(
            block_on(commit_ancestors(&meta, root)).unwrap(),
            [] as [CommitId; 0]
        );

        let walked = block_on(commit_history(&meta, third)).unwrap();
        assert_eq!(
            walked.iter().map(|c| c.id).collect::<Vec<_>>(),
            [third, second, root]
        );
        assert_eq!(walked[0].parents, [second]);
        assert!(walked[2].is_root());
    }

    fn history_ids(meta: &MemMeta, commit: CommitId) -> Vec<CommitId> {
        block_on(commit_history(meta, commit))
            .unwrap()
            .iter()
            .map(|c| c.id)
            .collect()
    }

    #[test]
    fn history_follows_the_parent_chain_at_equal_times() {
        let mut meta = MemMeta::default();
        let root = block_on(meta.create_commit(100, &[])).unwrap();
        let mid = block_on(meta.create_commit(100, &[root])).unwrap();
        let top = block_on(meta.create_commit(100, &[mid])).unwrap();
        assert_eq!(history_ids(&meta, top), [top, mid, root]);
    }

    fn range_ids(meta: &MemMeta, include: CommitId, exclude: CommitId) -> Vec<CommitId> {
        block_on(commit_range(meta, include, exclude))
            .unwrap()
            .iter()
            .map(|c| c.id)
            .collect()
    }

    #[test]
    fn a_range_leaves_out_the_excluded_history() {
        let mut meta = MemMeta::default();
        let root = block_on(meta.create_commit(100, &[])).unwrap();
        let base = block_on(meta.create_commit(200, &[root])).unwrap();
        let main = block_on(meta.create_commit(300, &[base])).unwrap();
        let dev = block_on(meta.create_commit(400, &[base])).unwrap();
        let tip = block_on(meta.create_commit(500, &[dev])).unwrap();
        let stray = block_on(meta.create_commit(600, &[])).unwrap();

        assert_eq!(range_ids(&meta, tip, main), [tip, dev]);
        assert_eq!(range_ids(&meta, main, tip), [main]);
        assert_eq!(range_ids(&meta, tip, base), [tip, dev]);
        assert_eq!(range_ids(&meta, base, tip), [] as [CommitId; 0]);
        assert_eq!(range_ids(&meta, tip, tip), [] as [CommitId; 0]);
        // An unrelated exclusion leaves the whole history.
        assert_eq!(range_ids(&meta, tip, stray), [tip, dev, base, root]);
    }

    #[test]
    fn a_range_leaves_out_excluded_commits_a_skewed_clock_reaches_first() {
        // `old` is behind `dev` in time but in `main`'s history: a
        // date-ordered cut-off would reach it from `dev` before the
        // exclusion walk from `main` marked it.
        let mut meta = MemMeta::default();
        let old = block_on(meta.create_commit(100, &[])).unwrap();
        let mid = block_on(meta.create_commit(50, &[old])).unwrap();
        let main = block_on(meta.create_commit(10, &[mid])).unwrap();
        let dev = block_on(meta.create_commit(200, &[old])).unwrap();

        assert_eq!(range_ids(&meta, dev, main), [dev]);
    }

    #[test]
    fn a_range_stops_at_the_newest_common_commit() {
        // `root`'s record is gone, so a walk that read either history to
        // its root would fail. Each side reads past `base` by no more than
        // the longer distance to it, which stops well above `root`.
        let mut meta = MemMeta::default();
        let root = block_on(meta.create_commit(0, &[])).unwrap();
        let mut base = root;
        for time in 1..30 {
            base = block_on(meta.create_commit(time, &[base])).unwrap();
        }
        let mut main = base;
        for time in 100..110 {
            main = block_on(meta.create_commit(time, &[main])).unwrap();
        }
        let dev = block_on(meta.create_commit(200, &[base])).unwrap();
        meta.forget_commit(root);

        assert_eq!(range_ids(&meta, dev, main), [dev]);
        assert_eq!(range_ids(&meta, main, base).len(), 10);
        assert_eq!(range_ids(&meta, base, dev), [] as [CommitId; 0]);
    }

    #[test]
    fn a_range_needs_both_commits() {
        let mut meta = MemMeta::default();
        let root = block_on(meta.create_commit(100, &[])).unwrap();
        let missing = CommitId([0xEE; 32]);
        for (include, exclude) in [(root, missing), (missing, root)] {
            assert_eq!(
                block_on(commit_range(&meta, include, exclude)).unwrap_err(),
                CommitError::UnknownCommit { id: missing }
            );
        }
    }

    #[test]
    fn a_parent_with_a_newer_clock_still_follows_its_child() {
        let mut meta = MemMeta::default();
        let root = block_on(meta.create_commit(300, &[])).unwrap();
        let child = block_on(meta.create_commit(100, &[root])).unwrap();
        let top = block_on(meta.create_commit(200, &[child])).unwrap();

        assert_eq!(history_ids(&meta, top), [top, child, root]);
    }

    #[test]
    fn ancestry_holds_the_commit_itself_and_its_history_only() {
        let mut meta = MemMeta::default();
        let root = block_on(meta.create_commit(100, &[])).unwrap();
        let child = block_on(meta.create_commit(200, &[root])).unwrap();
        let grandchild = block_on(meta.create_commit(300, &[child])).unwrap();
        let sibling = block_on(meta.create_commit(400, &[root])).unwrap();

        for (ancestor, descendant, expected) in [
            (root, root, true),
            (root, grandchild, true),
            (child, grandchild, true),
            (grandchild, root, false),
            (sibling, grandchild, false),
        ] {
            assert_eq!(
                block_on(is_ancestor(&meta, ancestor, descendant)),
                Ok(expected),
                "{ancestor} in {descendant}"
            );
        }
        let missing = CommitId([7; 32]);
        assert_eq!(
            block_on(is_ancestor(&meta, root, missing)),
            Err(CommitError::UnknownCommit { id: missing })
        );
    }

    #[test]
    #[should_panic(expected = "merge commits are not supported")]
    fn a_multi_parent_commit_is_rejected() {
        let mut meta = MemMeta::default();
        let root = block_on(meta.create_commit(100, &[])).unwrap();
        let left = block_on(meta.create_commit(200, &[root])).unwrap();
        let right = block_on(meta.create_commit(300, &[root])).unwrap();
        let merge = block_on(meta.create_commit(400, &[left, right])).unwrap();

        let _ = block_on(commit_parents(&meta, merge));
    }

    #[test]
    fn a_commit_only_inherits_from_its_own_ancestors() {
        use sekai_util::{ChunkHash, Dimension, RegionKind, chunk_coord::ChunkCoord};
        let mut meta = MemMeta::default();
        meta.with_head(Head::Branch(RefName::parse("main").unwrap()));
        let coord = ChunkCoord::new(Dimension::OVERWORLD, RegionKind::Region, 0, 0);
        let first_only = ChunkCoord::new(Dimension::OVERWORLD, RegionKind::Region, 1, 0);
        let first = block_on(meta.apply_commit_incremental(
            100,
            &[],
            &[
                CommitEntry::new(coord, Some(ChunkHash::new([1; 32]))),
                CommitEntry::new(first_only, Some(ChunkHash::new([3; 32]))),
            ],
        ))
        .unwrap()
        .id;
        // A second history: its root shares no ancestor with `first`. No
        // ref operation makes HEAD's branch unborn again, so the fake's
        // open fields stand in for one.
        meta.refs
            .remove(&Ref::branch(RefName::parse("main").unwrap()));
        let other = block_on(meta.apply_commit_incremental(
            200,
            &[],
            &[CommitEntry::new(coord, Some(ChunkHash::new([2; 32])))],
        ))
        .unwrap()
        .id;
        let child = block_on(meta.apply_commit_incremental(300, &[other], &[]))
            .unwrap()
            .id;

        // The child continues `other`, which holds a different blob.
        assert_eq!(
            block_on(meta.lookup_chunk(child, &coord))
                .unwrap()
                .map(|entry| entry.blob),
            Some(Some(ChunkHash::new([2; 32])))
        );
        // A sibling history's chunk never leaks into the child, even one
        // the child's own history never recorded.
        assert!(
            block_on(meta.lookup_chunk(child, &first_only))
                .unwrap()
                .is_none()
        );
        assert!(
            block_on(meta.lookup_chunk(first, &first_only))
                .unwrap()
                .is_some()
        );
        assert_eq!(
            block_on(meta.lookup_chunk(first, &coord))
                .unwrap()
                .map(|entry| entry.blob),
            Some(Some(ChunkHash::new([1; 32])))
        );
    }

    #[test]
    fn an_unknown_commit_is_not_a_root() {
        let meta = MemMeta::default();
        let id = CommitId([7; 32]);
        assert_eq!(
            block_on(commit_parents(&meta, id)).unwrap_err(),
            CommitError::UnknownCommit { id }
        );
        assert_eq!(
            block_on(commit_ancestors(&meta, id)).unwrap_err(),
            CommitError::UnknownCommit { id }
        );
        assert_eq!(
            block_on(commit_history(&meta, id)).unwrap_err(),
            CommitError::UnknownCommit { id }
        );
    }

    #[test]
    fn a_commit_cannot_name_a_missing_parent() {
        use crate::testing::MemError;
        let mut meta = MemMeta::default();
        let missing = CommitId([9; 32]);
        assert_eq!(
            block_on(meta.create_commit(100, &[missing])).unwrap_err(),
            MemError::UnknownParent { id: missing }
        );
        // A parent listed twice is recorded once.
        let root = block_on(meta.create_commit(100, &[])).unwrap();
        let child = block_on(meta.create_commit(200, &[root, root])).unwrap();
        assert_eq!(block_on(meta.commit_parents(child)).unwrap(), [root]);
    }

    #[test]
    fn repeating_a_commit_is_idempotent() {
        let mut meta = MemMeta::default();
        let first = block_on(meta.create_commit(100, &[])).unwrap();
        let again = block_on(meta.create_commit(100, &[])).unwrap();
        assert_eq!(first, again);
        assert_eq!(block_on(list_commits(&meta)).unwrap().len(), 1);
    }
}
