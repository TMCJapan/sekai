# ADR-0044: D1 repository registry for the remote worker

- Status: Accepted
- Date: 2026-12-01

## Context

ADR-0042 implemented `POST /v1/repos` up to validation and ADR-0043
added `GET /v1/repos`, but both left storage as a TODO: the worker had
no storage binding, so creation reported `created: true` without
recording anything and listing always returned an empty array.
The first hosted-surface state is the repository registry itself - the
set of `organization/name` addresses the worker hosts - which is small,
relational, and must survive worker restarts. Cloudflare D1 is the
serverless SQLite binding for the Workers runtime and needs no separate
service or credentials beyond the `wrangler.toml` entry.

## Decision

### Binding and schema

`wrangler.toml` binds D1 as `DB` with `migrations_dir = "migrations"`.
`0001_repositories.sql` creates:

```sql
CREATE TABLE repositories (
    organization TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT,
    PRIMARY KEY (organization, name)
) STRICT;
```

The address is the primary key, matching the `organization/name`
addressing rule (ADR-0041, ADR-0042) - there is no numeric repository
id. The description is nullable because the request field is optional.
Components arrive validated by `sekai_util::RepoName`; the table does
not duplicate the grammar, so the two cannot drift. Migrations are
applied with `wrangler d1 migrations apply <database> --local|--remote`
before serving.

### Idempotent creation

The handler runs one D1 batch - an implicit transaction - with two
statements:

```sql
INSERT INTO repositories (organization, name, description)
VALUES (?1, ?2, ?3)
ON CONFLICT (organization, name) DO NOTHING
RETURNING organization, name, description;

SELECT organization, name, description
FROM repositories
WHERE organization = ?1 AND name = ?2;
```

A row from the insert means this call created the repository and the
response reports `created: true`; no row means the address already
existed and the select returns the stored record with `created: false`.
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

The unfiltered listing drops the `WHERE` clause. Both answer an array
of `{organization, name, description}` summaries (ADR-0043).

A missing binding or a failed query is logged through `console_error!`
and answered as 500 `{"code": "storage_error", "message": ...}`;
validation failures keep their 400/422 codes from ADR-0042. A
description longer than 1024 bytes is rejected with 422
`invalid_description` before it is logged or stored.

## Consequences

- Repository creation and listing are durable; `docs/json.md`'s `repo`
  payloads now reflect stored records instead of stubs. This supersedes
  ADR-0043's storage limitation.
- D1 adds no crate dependency: the `d1` feature of the existing
  `worker` 0.9 dependency is enabled. The worker still compiles to
  `wasm32-unknown-unknown` and its unit tests still run natively.
- Only the registry is stored. Repository contents (blobs, trees,
  commits, refs) still have no wasm storage backend;
  `GET /v1/repos/{organization}/{name}`, sync, and auth remain out of
  scope.
- Deployments must create the D1 database and apply migrations before
  the worker serves traffic; the checked-in `database_id` is a
  placeholder until the first deployment replaces it.