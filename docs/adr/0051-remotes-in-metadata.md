# ADR-0051: Remotes live in the local metadata schema

- Status: Accepted
- Date: 2026-12-14

## Context

ADR-0041 planned the git-shaped `remote` command and left the storage
open: remotes would live in `config.toml`, never in the metadata schema.
The first implemented operation, `sekai remote add <name> <org/repo>
--remote <URL>`, needs a durable, queryable record now. The metadata
backend already owns every other store-local record (refs, scopes, and
worktrees), and `MetaStore` is the backend-neutral boundary through which
those records are read and written. Adding a second, ad-hoc file format
for one small table would split store-local state across two write paths
and two failure modes.

## Decision

- `sekai_util` gains `RemoteName` and `Remote { name, repo, base_uri }`.
  The name follows the shared ASCII name grammar with the path-shape
  restrictions a remote-tracking ref prefix needs; `repo` is the existing
  validated `RepoAddress`; `base_uri` is an opaque string the caller
  validated (the CLI accepts only `http` and `https`).
- `MetaStore` gains `create_remote`, `lookup_remote`, and `visit_remotes`
  (name order). `create_remote` refuses a duplicate name.
- `sekai-storage-local` stores remotes in a `remotes` table keyed by
  `name`, with `repo` and `base_uri` columns. Names and repository
  addresses re-validate on decode; empty values are rejected by the
  schema. The table stays local and is never synced.
- `sekai remote add NAME ORG/REPO --remote URL` validates all three
  arguments at parse time, canonicalizes the base URI (normalized origin
  plus path without trailing slashes), and stores the record. `sekai
  remote list` reports the stored records in name order.
- `STORE_VERSION` moves from 7 to 8. The usual pre-release policy applies:
  old stores are recreated, not migrated.
- This supersedes ADR-0041's placement of remotes in `config.toml`; the
  rest of ADR-0041's sync design is unchanged.

## Consequences

- Remote reads and writes join every other store operation in one
  transactional SQLite path with the same version gate and opener
  semantics.
- The metadata schema now holds store-local configuration as well as
  history, so the schema's "source of truth only" rule applies to remotes
  as it does to refs: remotes are part of the local store, not derived
  state, and never travel through fetch or push.
- Out of scope for this change: `remote remove`, `remote set-url`, and
  the sync verbs that consume the record.
