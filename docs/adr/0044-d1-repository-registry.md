# ADR-0044: D1 repository registry for the remote worker

- Status: Superseded in part by [ADR-0045](0045-organization-membership.md) and [ADR-0050](0050-fork-networks-share-history.md)
- Date: 2026-12-01

## Context

ADR-0042 implemented `POST /v1/repos` up to validation and ADR-0043
added `GET /v1/repos`, but both left storage as a TODO: the worker had
no storage binding, so creation reported `created: true` without
recording anything and listing always returned an empty array.
The first hosted-surface state is the repository registry itself - the
set of `organization/name` addresses the worker hosts - which is small,
relational, and must survive worker restarts. The address is a locator,
not an identity: rename and transfer change it, so rows that later
reference a repository must key on something immutable. Cloudflare D1 is
the serverless SQLite binding for the Workers runtime and needs no
separate service or credentials beyond the `wrangler.toml` entry.

## Decision

### Binding and schema

`wrangler.toml` binds D1 as `DB` with `migrations_dir = "migrations"`.
`0001_repositories.sql` creates:

```sql
CREATE TABLE repositories (
    id BLOB NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    organization TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT,
    UNIQUE (organization, name)
) STRICT;
```

The primary key is an opaque UUID v7 generated when the repository is
created - GitHub's immutable repository id, not a numeric path segment
(ADR-0041 rejects those). The address is a unique locator instead of
the key: rename and transfer become an `UPDATE` of `organization` and
`name`, and future rows (blobs, refs, commits) can reference `id`
without learning the new address. Version 7 keeps ids time-ordered, so
the primary-key B-tree gains insertion locality while the random tail
keeps them unique without coordination. The id is stored as the
16-byte BLOB form and is internal: it never appears in a response, so
the wire format keeps its `organization/name` addressing. The
`CHECK (length(id) = 16)` constraint pins that width in the schema, so
any caller that binds a different blob fails the insert instead of
silently breaking the identity invariant. `uuid` 1.29.3
supplies it with the `v7` and `js` features, where `js` routes time and
randomness through `Date.now` and Web Crypto on wasm.
The description is nullable because the request field is optional.
Components arrive validated by `sekai_util::RepoName`; the table does
not duplicate the grammar, so the two cannot drift. Migrations are
applied with `wrangler d1 migrations apply <database> --local|--remote`
before serving.

### Idempotent creation

The handler runs one D1 batch - an implicit transaction - with two
statements:

```sql
INSERT INTO repositories (id, organization, name, description)
VALUES (?1, ?2, ?3, ?4)
ON CONFLICT (organization, name) DO NOTHING
RETURNING organization, name, description;

SELECT organization, name, description
FROM repositories
WHERE organization = ?1 AND name = ?2;
```

The handler generates a fresh UUID v7 for `?1` and binds its 16-byte
form as a BLOB before the batch. A row from the insert means this call
created the repository and the response reports `created: true`; no row
means the address already existed and the select returns the stored
record - same description - with `created: false`. A conflicting
insert's generated id is simply discarded, so re-creation never
re-identifies a repository.
The stored description wins on re-creation, like `git init` leaving an
existing repository untouched. Both statements see the batch's own
insert, so the select always returns a row for a valid address.

### Listing

`GET /v1/repos` reads the registry in address order, optionally
filtered by `?organization=`:

```sql
SELECT organization, name, description
FROM repositories
WHERE organization = ?1
ORDER BY organization, name;
```

The unfiltered listing drops the `WHERE` clause; the unique
`(organization, name)` index still covers the order. Both answer an
array of `{organization, name, description}` summaries (ADR-0043); the
internal `id` is not selected, so the listing payload is unchanged.

A missing binding or a failed query is logged through `console_error!`
and answered as 500 `{"code": "storage_error", "message": ...}`;
validation failures keep their 400/422 codes from ADR-0042. A
description longer than 1024 bytes is rejected with 422
`invalid_description` before it is logged or stored.

## Consequences

- Repository creation and listing are durable; `docs/json.md`'s `repo`
  payloads now reflect stored records instead of stubs. The immutable
  `id` stays internal, so the wire format does not change. This
  supersedes ADR-0043's storage limitation.
- D1 itself adds no crate dependency: the `d1` feature of the existing
  `worker` 0.9 dependency is enabled. UUID generation adds `uuid`
  1.29.3 (`v7` + `js`), a pure-Rust time/id crate whose wasm path uses
  the Workers runtime's own clock and Web Crypto. The worker still
  compiles to `wasm32-unknown-unknown` and its unit tests still run
  natively.
- Rename and transfer have their identity foundation but no endpoint
  yet; both become updates of the address columns while `id` stays
  fixed. Only the registry is stored. Repository contents (blobs,
  trees, commits, refs) still have no wasm storage backend;
  `GET /v1/repos/{organization}/{name}`, sync, and auth remain out of
  scope.
- ADR-0050 adds a `histories` table and a `history_id` foreign key to
  this row, so a fork shares its source's commit namespace; the address
  and immutable `id` are unchanged.
- Deployments must create the D1 database and apply migrations before
  the worker serves traffic; the checked-in `database_id` is a
  placeholder until the first deployment replaces it.