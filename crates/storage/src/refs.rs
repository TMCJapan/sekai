//! Ref objects: the store's named, movable pointers to commits.
//!
//! A ref names a commit and moves with the history it names. Each
//! worktree's HEAD names a branch (or holds a commit), and new commits land
//! on the HEAD of the worktree the store was opened from. Reads here are
//! pure lookups; the mutations live in [`MetaStore`] and the app layer.

use alloc::vec::Vec;

use sekai_util::{
    CommitRef, Ref, RefKind,
    worktree::{Head, HeadState},
};

use crate::graph::CommitError;
use crate::meta::{MetaStore, Repository};

/// List the refs of `kind` in full refname order (byte-wise, the order
/// `Ref` compares by).
pub async fn list_refs_of<M: Repository>(
    meta: &M,
    kind: RefKind,
) -> Result<Vec<CommitRef>, CommitError<M::Error>> {
    let mut out = Vec::new();
    meta.visit_refs(|r| {
        if r.name.kind == kind {
            out.push(r.clone());
        }
        true
    })
    .await
    .map_err(CommitError::Meta)?;
    Ok(out)
}

/// The HEAD of the worktree the store was opened from, resolved against
/// the refs (see [`resolve_head`]).
pub async fn head_state<M: MetaStore>(meta: &M) -> Result<HeadState, M::Error> {
    resolve_head(meta, meta.head().await?).await
}

/// `head`, any worktree's, resolved against the refs: a branch without a
/// ref is unborn, as in a fresh store.
pub async fn resolve_head<M: Repository>(meta: &M, head: Head) -> Result<HeadState, M::Error> {
    match head {
        Head::Branch(branch) => {
            let record = meta.lookup_ref(&Ref::branch(branch.clone())).await?;
            Ok(match record.map(|record| record.commit) {
                Some(commit) => HeadState::Attached { branch, commit },
                None => HeadState::Unborn { branch },
            })
        }
        Head::Detached(commit) => Ok(HeadState::Detached { commit }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{MemMeta, block_on};
    use sekai_util::{CommitId, RefName};

    #[test]
    fn lists_refs_of_a_kind_in_refname_order() {
        let mut meta = MemMeta::default();
        let root = block_on(meta.create_commit(100, &[])).unwrap();
        let branch = |name| Ref::branch(RefName::parse(name).unwrap());
        for name in ["main", "feature/b", "feature/a"] {
            block_on(meta.create_ref(&branch(name), root)).unwrap();
        }
        let remote = |name| Ref::remote(RefName::parse(name).unwrap());
        for name in ["origin/main", "origin/feature"] {
            block_on(meta.create_ref(&remote(name), root)).unwrap();
        }
        let tag = |name| Ref::tag(RefName::parse(name).unwrap());
        for name in ["v2", "main", "v1"] {
            block_on(meta.create_ref(&tag(name), root)).unwrap();
        }
        let listed = |kind| -> Vec<Ref> {
            block_on(list_refs_of(&meta, kind))
                .unwrap()
                .into_iter()
                .map(|record| record.name)
                .collect()
        };
        assert_eq!(
            listed(RefKind::Branch),
            ["feature/a", "feature/b", "main"].map(branch)
        );
        assert_eq!(
            listed(RefKind::Remote),
            ["origin/feature", "origin/main"].map(remote)
        );
        assert_eq!(listed(RefKind::Tag), ["main", "v1", "v2"].map(tag));
    }

    #[test]
    fn head_resolves_against_the_refs() {
        let mut meta = MemMeta::default();
        let main = RefName::parse("main").unwrap();
        assert_eq!(
            block_on(head_state(&meta)),
            Err(crate::testing::MemError::UnknownWorktree)
        );

        meta.with_head(Head::Branch(main.clone()));
        assert_eq!(
            block_on(head_state(&meta)),
            Ok(HeadState::Unborn {
                branch: main.clone()
            })
        );

        let root = block_on(meta.apply_commit_incremental(100, &[], &[]))
            .unwrap()
            .id;
        assert_eq!(
            block_on(head_state(&meta)),
            Ok(HeadState::Attached {
                branch: main,
                commit: root
            })
        );

        let detached = CommitId([7; 32]);
        meta.with_head(Head::Detached(detached));
        assert_eq!(
            block_on(head_state(&meta)),
            Ok(HeadState::Detached { commit: detached })
        );
    }
}
