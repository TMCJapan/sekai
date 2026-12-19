# ADR-0054: Accept abbreviated commit IDs in revisions

- Status: Accepted
- Date: 2026-12-19

## Context

Commit arguments accept only the full 64-character Blake3 hash or a ref
name. Full hashes are long to type in recovery commands, while refs are
mutable and do not name an immutable snapshot. Git accepts any unique
prefix of an object ID of at least 4 hex digits, rejects prefixes shared by
several objects, and lets a ref shadow a spelling that could also be an
abbreviated ID.

## Decision

- Parse 4-63 hex digits as `RevisionBase::ShortCommit` (case-insensitive),
  matching Git's minimum abbreviation length of 4. Shorter hex spellings
  remain ordinary ref names, and 64 digits remain exact commit IDs.
- Resolve a short commit ID against the store as Git does. A ref whose
  name equals the spelling is looked up first and shadows the hash; sekai
  resolves it without Git's advisory warning (deviation: the storage
  boundary carries no warning channel). Otherwise every stored commit is
  matched by hex prefix. One match resolves; zero matches fail with
  `UnknownCommitPrefix`; several matches fail with `AmbiguousCommit`
  listing every candidate in local record order rather than guessing.
- `~<n>` steps apply to the resolved commit as for any other base. The
  same resolution path serves every CLI command that accepts a revision
  (`checkout`, `log`, `diff`, `restore`, `branch`, `tag`), so no command
  gets a separate parser.

## Consequences

- Recovery commands can use the abbreviated IDs users see in `worktree
  list` (and the prefixes of `log` IDs), while immutable snapshot choice
  stays unambiguous: colliding prefixes error loudly.
- Prefix resolution scans stored commits through `MetaStore::visit_commits`;
  no trait or schema change is needed, and a backend can add an indexed
  prefix lookup later without changing the revision contract.
- This supersedes ADR-0020's "abbreviated hashes are not accepted" clause
  (the rest of ADR-0020 and ADR-0027 remain in force).
