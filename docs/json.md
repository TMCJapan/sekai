# JSON output (`--json`)

Machine-readable contract for scripts and AI agents. Every command that
produces output accepts a per-command `--json` flag: stdout carries exactly
one JSON document, stderr stays silent on success, and colors never appear
in JSON output.

`--timing` is orthogonal to `--json`. Human mode plus `--timing` prints the
report line followed by a timing table; JSON mode plus `--timing` merges
the same timing block into the single document. Without `--timing`, JSON
carries the bare result only.

## Flag matrix

| Command | `--json` | `--timing` | Notes |
|---|---|---|---|
| `init` | store record | n/a | no phases exist |
| `commit` | report (+timings with `--timing`) | table + JSON block | regions list is timing detail, JSON-only |
| `status` | preview (+timings with `--timing`) | table + JSON block | read-only: never writes to world or store |
| `checkout` | report (+timings with `--timing`) | table + JSON block | |
| `restore` | report (+timings with `--timing`) | table + JSON block | checkout's payload; selection required |
| `switch` | report (+timings with `--timing`) | table + JSON block | checkout's counts plus the branch |
| `log` | commit array (+stats with `--stat`) | n/a | no phases exist |
| `scope` | record, deletion record, or scope array | n/a | no phases exist |
| `cache` | clean record or update report (+timings with `--timing`) | table + JSON block (`update` only) | `clean` has no phases |
| `diff` | single array, grouped array (multi), or timed object | table + JSON block | `--in`/`--region` select chunks; one chunk keeps the single shape |
| `branch` | branch array | n/a | no phases exist |
| `tag` | tag array, written tag, or deleted tag array | n/a | no phases exist |
| `worktree` | worktree array (`list`) or removal record (`remove`) | n/a | no phases exist |
| `config` | entry record, key record, or entry array | n/a | no phases exist |
| `auth` | login, status, or logout record | n/a | status and logout read the local credential store only |
| `repo` | record or repository array | n/a | no phases exist |
| `remote` | record or remote array | n/a | no phases exist |
| `fetch` | remote report or remote report array (`--all`) | n/a | no phases exist |
| `push` | remote report | n/a | no phases exist |
| `clone` | clone report (+timings with `--timing`) | table + JSON block | `--no-checkout` skips the rebuild |

Without `--timing`, `--json` emits the bare result. With `--timing`,
the report that would be a bare array (`diff`) is promoted to an object
holding the array (`diffs`) plus the timing block; object reports
(commit/status/checkout/restore/switch/cache update) append the block in place.

## Envelope

Every invocation prints exactly one JSON object to stdout:

```jsonc
// success
{"command": "<name>", "status": "ok", "result": <command payload>}
// failure (exit code 1)
{"command": "<name>", "status": "error", "error": "<full context chain>"}
```

`command` is one of `init`, `clone`, `commit`, `status`, `checkout`, `restore`, `switch`, `log`, `scope`, `cache`, `diff`, `branch`, `tag`, `worktree`, `config`, `auth`, `repo`, `remote`, `fetch`, `push`.
The error string is the full anyhow context chain (outermost message
first, then `Caused by:` lines), JSON-escaped.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Success; stdout holds the `ok` envelope. |
| 1 | Runtime failure; stdout holds the `error` envelope. |
| 2 | Usage error (unknown flags, bad values). clap prints its own human-readable error to stderr. |

## Compatibility

Change (ADR-0054): revisions accept an abbreviated commit ID (4-63 hex
digits) that uniquely matches a stored commit, case-insensitively. A ref
of the same spelling takes precedence. An ambiguous prefix is a runtime
error envelope (`short object ID <prefix> is ambiguous: <candidates>`),
and a prefix matching nothing is `unknown commit: <prefix>`. Existing
payload shapes are unchanged.

Semantics change (ADR-0051): a whole-world `commit` fuses the cache update
and the record into one pass. In `commit --timing`, `total_ms` is now the
fused run's wall time (`CommitTimings.total`) rather than the sum of two
passes, and `cache_ms` measures the cache-put subset of that run instead of
a separate pre-commit pass. Field names and shapes are unchanged; a partial
scope still runs the two passes (ADR-0034) and reports their sum.

Change: the new `switch` command (`switch <world> <branch>`) rebuilds
the whole world from an existing branch, then points HEAD at it, and
`command` gains the value `switch`. See the `switch` payload below.

Change: `log` takes a range, `log <a>..<b>`: the commits `b`'s history
holds and `a`'s does not, in the same order and shape as `log <b>`. An
omitted side is HEAD (`main..`, `..dev`). A range with more than one
`..`, or Git's `...`, is a usage error (exit 2); a range that selects
nothing is an empty array.

Breaking change: `log` shows the history of HEAD - its commit, then
its ancestors - newest first, instead of every stored commit oldest
first. Commits outside that history, such as other branches', are left
out. `log <revision>` shows that revision's history instead, and HEAD on an
unborn branch is a runtime error envelope (`your current branch 'main'
does not have any commits yet`), where an empty store used to give an
empty array. The commit objects are unchanged.

Change: the new `auth` command adds `login` and `status`. `login` returns
the account and expiry the remote granted; `status` returns the locally
stored credential, its expiry, and its storage backend. See the `auth`
payload below.

Change: `auth` gains `logout`, which removes the locally stored credential
for a remote. The remote session is not revoked and stays valid until it
expires or is revoked from the account page. See the `auth` payload below.

Semantics change: a revision's name resolves to a tag as well as a
branch or a remote-tracking ref, and may be qualified (`tags/v1`,
`heads/main`, `remotes/origin/main`, `refs/tags/v1`). A name more than
one ref matches is a runtime error envelope (`refname 'main' is
ambiguous: refs/tags/main, refs/heads/main`); a branch no longer
shadows a remote-tracking ref of the same name.

Change: the new `tag` command lists, creates (`tag [-f] <name>
[<commit>]`), and deletes (`tag -d <tag>...`) lightweight tags, and
`command` gains the value `tag`. See the `tag` payload below.

Change: `branch` gains rename (`branch -m` / `-M [<old>] <new>`), which
returns the renamed branch with its old name. See the `branch` payload
below.

Change: `branch` gains create (`branch [-f] <name> [<start>]`) and
delete (`branch -d` / `-D <branch>...`). Create returns the written ref,
delete an array of the deleted ones; the listing payload is unchanged.
See the `branch` payload below.

Semantics change: `branch` lists an unborn branch only from the worktree
whose HEAD names it. A linked worktree no longer lists the main
worktree's unborn `main`. The payload shape is unchanged.

Change: the `clone` command initializes a store, registers the remote
(default `origin`), fetches its refs, activates the remote's active branch
(or the one named with `--branch`), and checks out its tip (unless
`--no-checkout`), mirroring `git clone`. `command` gains the value `clone`;
see the `clone` payload below.

Change: the `push` command uploads objects and updates refs on a registered
remote, leaving the world untouched, and updates local remote-tracking refs
after an accepted push. `command` gains the value `push`; see the `push`
payload below.

Change: the `fetch` command downloads objects and updates remote-tracking
refs (and selected tags) from a registered remote, leaving local branches
and the world untouched. See the `fetch` payload below.

Change (ADR-0051): the `remote` command is added with `add` and `list`.
`command` gains the value `remote`; payloads are the stored remote record
and the remote array. See the `remote` payload below.

Change (ADR-0043): the `repo` command gains `list`. Its payload is an
array of repository summaries; `create` keeps its existing record
payload. See the `repo` payload below.

Change (ADR-0042): the `repo` command is added, with `create` as its
first operation. `command` gains the value `repo`; its payload is the
repository record the remote reports. See the `repo` payload below.

Change (ADR-0040): the `config` command is added. `command` gains the
value `config`; its payloads are the entry record, the key record, and
the entry array below. Existing commands are unchanged.

Change: `worktree` gains a `remove` subcommand (`worktree remove [-f]
<worktree>`), mirroring `git worktree remove`. It returns a removal
record; see the `worktree` payload below. The positional is the store
location the worktree opens (its store link file). The main worktree and
an unregistered location are refused, as Git refuses them; `--force` is
accepted (and repeatable) but inert, since sekai worktrees carry no dirty
or locked state. Removal deletes the store link and the registration row
only — the world directory the worktree backs up is left untouched.

Change: the new `worktree` command lists worktrees (`worktree list`),
and `command` gains the value `worktree`. See the `worktree` payload
below. The human and `--porcelain` output mirror `git worktree list`;
`--json` is exclusive with `--porcelain`/`-z`.

Change: the new `branch` command lists branches, and `command` gains
the value `branch`. See the `branch` payload below.

Change (ADR-0039): the `restore` command is added. `command` gains the
value `restore`; its payload is checkout's shape under git-restore
defaults (default source HEAD, required selection, `--overlay` keeps
source-unknown files). Existing commands are unchanged.

Change: commit arguments (`checkout`, `diff`) take a revision: a
64-character commit ID, a branch, a remote-tracking ref (`origin/main`),
`HEAD`, or `@`, optionally followed by one `~<n>` (`HEAD~1`). A
malformed revision is a usage error (exit 2); a revision that names
nothing, such as a step past the root commit (`unknown revision:
HEAD~5`) or HEAD on an unborn branch, is a runtime error envelope.

Breaking change: the `ref` command is removed. `command` no longer takes
the value `ref`, and the ref record, deletion record, and ref array
payloads are gone. Commits still move the active ref, and commit
arguments still accept a bare ref name.

Semantics change (ADR-0034): `commit` no longer populates the region-image
cache as part of recording; the command runs the `update_cache` pass
first, then records. In `commit --timing`, `cache_ms` now measures that
pre-commit update pass and `total_ms` spans both passes; field names and
shapes are unchanged. The app-level `commit` operation writes no cache
entries - population is exclusively `update_cache`.

Breaking change (ADR-0027): metadata schema 17 replaces delta history
with content-addressed snapshot trees. Old stores fail with an unsupported
schema error and must be recreated; commit IDs change.
`--keep-tombstoned-chunks` / `--keep-post-commit-chunks` both preserve
live chunks absent from a commit-known region (absence alone no longer
distinguishes a tombstone from a post-commit chunk).

Breaking change: the `gc` and `prune` commands are removed; commits and
blobs are append-only and the store never deletes either. `command` no
longer takes the values `gc` or `prune`, and their payloads are gone.

Breaking change (ADR-0026): store creation moves from `commit` to the new
`init` command. `commit` (and every other command except `init`) now fails
on a missing store instead of creating one; run `sekai init` first. The
envelope's `command` gains the value `init`.

Breaking change (ADR-0025): the `clone` command (alias `export`) is
removed. `command` no longer takes the value `clone`, and the clone
payload (including the `clone_files_ms` phase) is gone.

Breaking change (ADR-0023): `commit --json` no longer carries
`skipped_regions` or `carried_chunks` (always 0 since PR #151 removed
region skipping), and the `--timing` phases of `commit` and `status` no
longer carry `fingerprint_ms` (no fingerprint is computed).

Breaking change (PR #145): `log --json` no longer carries the `tags`
field on commit objects (tags were removed in favor of refs). Consumers
that read `tags` must be updated; the array was always empty after this
release for newly produced stores.

## Result payloads

All durations are integer milliseconds. Paths are OS strings as observed.
Commit arguments to `checkout` and `diff` accept `<id>` or a bare ref
name; payloads always carry the resolved numeric ID.

### `init`

```jsonc
{"store": ".sekai", "created": true}
```

`store` is the `--store` value as given. `created` is `true` when this run
materialized the store and `false` when it re-initialized an existing one
(idempotent, like `git init`). `init` registers the store itself as its
main worktree, with HEAD unborn on `main`; a re-initialization keeps
that registration and its HEAD.

### `commit`

Without `--timing`:

```jsonc
{
  "commit": "3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f", "chunks": 101, "new_blobs": 5,
  "tombstones": 0
}
```

With `--timing` the `total_ms`/`phases`/`regions` block is appended:

```jsonc
{
  "commit": "3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f", "chunks": 101, "new_blobs": 5,
  "tombstones": 0, "total_ms": 123,
  "phases": {
    "discover_ms": 1, "universe_load_ms": 10, "region_open_ms": 3,
    "ingest_ms": 40, "hash_ms": 5, "cas_put_ms": 30, "db_apply_ms": 20,
    "cache_ms": 12
  },
  "regions": [
    {"path": "/w/region/r.0.0.mca", "chunks": 60,
     "open_ms": 1, "ingest_ms": 20, "hash_ms": 2, "cas_ms": 15}
  ]
}
```

`sekai commit` populates the region-image cache in the same ingest for a
whole-world scope (ADR-0051): `cache_ms` measures the cache-put subset of
that run, `total_ms` spans the whole run, and the remaining phases and
`regions` rows describe the shared ingest and record. A partial scope falls
back to running the commit-free cache update before recording (ADR-0034):
`cache_ms` measures that update pass, `total_ms` spans both passes, and the
remaining phases and `regions` rows describe the commit itself. With
`--no-cache` population is skipped: `cache_ms` is `0`, `total_ms` spans the
commit alone, and the payload shape is unchanged.

### `status`

```jsonc
{
  "clean": false, "latest": "2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a", "changed_regions": 1,
  "new_files": 0,
  "deleted_files": 0, "new_chunks": 3, "tombstones": 1, "new_blobs": 2,
  "total_ms": 50,
  "phases": {"discover_ms": 1, "universe_load_ms": 3, "region_open_ms": 4,
             "ingest_ms": 30, "hash_ms": 10}
}
```

The `total_ms`/`phases` block appears only with `--timing`.
`latest` is `null` when no commit exists yet. Counts describe what a
commit would record; nothing is written. `latest` is the commit the
preview is measured against - the commit of the opened worktree's HEAD,
which is what the next commit would continue.

### `checkout`

```jsonc
{
  "files_written": 2, "files_deleted": 1, "chunks_restored": 90,
  "total_ms": 200,
  "phases": {"plan_ms": 50, "discover_ms": 5, "checkout_files_ms": 140}
}
```

The `total_ms`/`phases` block appears only with `--timing`.

Restore strategy flags (`--keep-post-commit-files`,
`--keep-post-commit-chunks`, `--keep-tombstoned-chunks`,
`--on-missing-blob`, `--on-missing-file`) change what is written or
deleted, so the counts reflect the applied policy; the payload shape is
unchanged.

### `restore`

```jsonc
{
  "files_written": 1, "files_deleted": 0, "chunks_restored": 40,
  "total_ms": 120,
  "phases": {"plan_ms": 30, "discover_ms": 4, "checkout_files_ms": 80}
}
```

The payload is checkout's (ADR-0039): restore is a scoped checkout under
git-restore defaults, so the counts and the `total_ms`/`phases` block
(the latter only with `--timing`, phase names included) are identical.
`--overlay`, `--on-missing-blob`, and `--on-missing-file` change what is
written or deleted; the payload shape is unchanged.

### `switch`

```jsonc
{
  "branch": "refs/heads/dev",
  "commit": "1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b",
  "switched": true,
  "files_written": 2, "files_deleted": 1, "chunks_restored": 90,
  "total_ms": 200,
  "phases": {"plan_ms": 50, "discover_ms": 5, "checkout_files_ms": 140}
}
```

`branch` is the full refname HEAD names after the run, and `commit` the
commit that branch names, `null` while it is unborn. The counts and the
`total_ms`/`phases` block (the latter only with `--timing`) are
checkout's: a switch is a strict whole-world checkout of the branch, and
HEAD moves only once it has finished, so with `switched` `true` the
world holds `commit`. Uncommitted world changes are overwritten, not
checked for.

A switch to HEAD's own branch touches nothing: `switched` is `false`,
the counts are `0`, there is no timing block even with `--timing`, and
the world is left as it was, so it need not hold `commit`. A branch that
does not exist (`invalid reference: <branch>`), or that another
worktree's HEAD names, is an `error` envelope, and neither the world nor
HEAD changes. If the store refuses to move HEAD after the rebuild,
because another write moved HEAD or the branch in between, the envelope
says the world was rebuilt and HEAD was not switched.

`<branch>` is a branch's short name, never a revision: `~<n>`, `HEAD`,
and a commit ID are usage errors (exit 2), and `heads/main` names the
branch `heads/main`, not `main`.

### `log`

```jsonc
[{"id": "2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a", "created_at_ms": 1700000001000},
 {"id": "1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b", "created_at_ms": 1700000000000}]
```

The array is the history of HEAD, or of the revision given, less the
history of the excluded side of an `<a>..<b>` range, in `git log`
order: newest first by creation time, with commits of one time in
the order the walk reached them. A parent is listed only after the child
the walk reached it from, even when a clock that ran backwards made the
parent newer.
Timestamps are raw Unix millis (RFC 3339 rendering stays human-only).
With `--stat`, per-commit change statistics are appended in place:

```jsonc
[{"id": "1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b", "created_at_ms": 1700000000000,
  "fresh_chunks": 2, "fresh_tombstones": 0, "new_blobs": 1,
  "effective_chunks": 2}]
```

`fresh_chunks`/`fresh_tombstones` count the tree diff against the
commit's first parent, `new_blobs` its distinct new present blobs, and
`effective_chunks` the live chunks in the snapshot.

### `scope`

Create (`scope create <name> (--in ... | --region ...)...`) returns the
record as stored:

```jsonc
{"name": "spawn", "areas": [{"dim": -817260936, "x0": -8, "z0": -8, "x1": 7, "z1": 7}],
 "created_at_ms": 1700000000000}
```

`areas` holds inclusive chunk rectangles with the raw integer `dim`
code (`-817260936` is the overworld), sorted by `(dim, x0, z0, x1, z1)` with duplicates removed. A
chunk (`--in DIM:x,z`) is stored as its 1x1 rectangle and a region
(`--region DIM:RX,RZ`) as its 32x32 one, so the spelling used at
creation is not kept. A replacement (`--force`) keeps the original
`created_at_ms`.

Deletion returns `{"name": "spawn"}`. `scope list` lists all scopes in
name order as an array of records.

`commit`, `status`, `checkout`, and `diff` select a saved
scope with `--scope NAME`; their payloads do not change.

### `cache`

Clean (`cache clean`) returns the number of removed entries:

```jsonc
{"entries": 3}
```

The region-image cache is derived state (ADR-0029): cleaning it only costs
performance on later commits, never changes what a commit or checkout
reads or writes, so it is always safe to run for capacity reduction. The
next commit rebuilds the entries it needs (`cache update` warms them
without a commit). `entries` is `0` when the cache was already empty;
cleaning is idempotent.

Update (`cache update [--world PATH]`) returns what the pass populated:

```jsonc
{"files": 4, "chunks": 101, "entries": 3, "existing": 1, "empty": 0}
```

With `--timing` the `total_ms`/`phases` block is appended:

```jsonc
{
  "files": 4, "chunks": 101, "entries": 3, "existing": 1, "empty": 0,
  "total_ms": 120,
  "phases": {"discover_ms": 1, "ingest_ms": 80, "hash_ms": 30, "cache_ms": 20}
}
```

`files` counts region files visited, `chunks` the chunks hashed, `entries`
the cache entries newly inserted, `existing` the entries already present
(first-image-wins kept the original), and `empty` the files holding no
chunks (they name no region node and cache nothing). `hash_ms` is a subset
of `ingest_ms`; `cache_ms` covers the cache writes. The pass writes only
cache entries - no CAS blobs, no history metadata, no commit
(ADR-0033) - and works on a store with no commits yet. A corrupt or
unsupported chunk fails the run loudly and writes no new entries; a cache
write failure fails it too.

### `diff`

Single chunk (one `--in DIM:x,z` selection), or any selection with
changes, emits the chunk coordinates that differ (no per-tag entries):

```jsonc
[
  {"coord": {"dim": 0, "kind": 0, "x": 1, "z": 2}}
]
```

Several chunks (repeated `--in`, `--region`, or no
selection for the whole world) group entries per coordinate, omitting
chunks without differences. Rectangle selections expand fully with no
size cap: a huge rectangle enumerates every chunk inside it.

```jsonc
[
  {"coord": {"dim": 0, "kind": 0, "x": 1, "z": 2}, "entries": [
    {"path": "Status", "type": "modified", "old": "\"full\"", "new": "\"empty\""}
  ]}
]
```

`coord` uses raw integer `dim`/`kind` codes. The list contains
only chunks with differences: absent on both sides yields nothing, so
missing coordinates never error (sparse `entities`/`poi` diff empty).
A payload that has no chunk hash - corrupt, truncated, or of a schema this
version does not read - fails loudly.

With `--timing` the array moves under `diffs` and the timing block is
appended (single and grouped alike):

```jsonc
{
  "diffs": [{"coord": {"dim": 0, "kind": 0, "x": 1, "z": 2}}],
  "total_ms": 12,
  "phases": {"blob_fetch_ms": 5, "decompress_ms": 4, "diff_compute_ms": 2}
}
```

`blob_fetch` covers commit-side metadata lookup plus world-side region
acquisition; `decompress` world-side decompression and digesting (the
commit side is a recorded digest, so it contributes nothing); `diff_compute`
the digest comparison. Commit-ID resolution and coordinate enumeration stay
outside the measured phases.

### `branch`

`branch` returns an array of every branch in full refname order:

```jsonc
[{"name": "refs/heads/dev", "commit": "1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b", "head": false},
 {"name": "refs/heads/main", "commit": null, "head": true}]
```

`name` is the full refname. `commit` is `null` while the branch is
unborn: a fresh store lists `main` that way, before its first commit.
Only the opened worktree's own unborn branch is listed; another
worktree's has no ref yet and does not appear.
`head` is `true` on HEAD's branch. There are no patterns; filter with
`jq` (`.result[] | select(.name | startswith("refs/heads/feature/"))`).

`branch [-f] <name> [<start>]` returns the branch it wrote, `start`
(default HEAD's commit) resolved:

```jsonc
{"name": "refs/heads/dev", "commit": "1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b"}
```

`branch -d` / `-D <branch>...` returns the deleted branches in argument
order, each with the commit it named:

```jsonc
[{"name": "refs/heads/dev", "commit": "1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b"}]
```

`branch -m` / `-M [<old>] <new>` returns the renamed branch, HEAD's
when `<old>` is omitted, with the name it had. `commit` is `null` for an
unborn branch, whose HEADs alone are renamed:

```jsonc
{"name": "refs/heads/trunk", "old": "refs/heads/main", "commit": null}
```

Every worktree whose HEAD names the branch follows the new name. An
unborn branch is never renamed over an existing one, even with `-M`
(deviation: Git moves its HEADs onto that branch's commit).

Deletion stops at the first failure, leaving the branches after it
(deviation: Git reports each failure and carries on), and the run is
then an `error` envelope, though the branches before the failure are
gone. The human output prints each deletion as it lands, so it shows
them. A branch any worktree's HEAD names is never created, moved, deleted,
or renamed onto, unborn too (deviation: Git creates the unborn branch a
HEAD names, and renames onto it); the refusal names no worktree path.

### `tag`

`tag` returns an array of every tag in full refname order:

```jsonc
[{"name": "refs/tags/v1", "commit": "1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b"}]
```

`tag [-f] <name> [<commit>]` returns the tag it wrote, `commit`
(default HEAD's commit) resolved, and `tag -d <tag>...` the deleted tags
in argument order, each with the commit it named. Both use the record
above. Without `-f`, an existing tag is refused; `-f` goes only with
creation (exit 2 otherwise). Deletion stops at the first failure, as
`branch -d` does. A tag may share its short name with a branch; `name`
tells them apart.

### `worktree`

`worktree list` returns an array of every worktree the store backs up:
the store's own (main) one first, then the linked ones in path order,
as Git lists them. Worktrees are a local-backend feature (ADR-0038).

```jsonc
[{"path": "/srv/world/.sekai", "commit": "1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b", "branch": "refs/heads/main", "main": true},
 {"path": "/srv/world-2/.sekai", "commit": null, "branch": "refs/heads/feature", "main": false}]
```

`path` is the absolute store location the worktree opens: the store
root as this invocation opened it for the main one, and the store link
file for a linked one, with the link's parent directory resolved through
the filesystem (symlinks and `..`).
`commit` is the HEAD commit's full ID, or `null` while unborn - a HEAD
on a branch with no commits yet, as in `branch`. `branch` is the full
refname HEAD sits on, or `null` when HEAD is detached. `main` is `true`
on the store's own worktree.

The human and `--porcelain` output (including `-z`) mirror
`git worktree list`: the main worktree first, abbreviated HEADs padded
to a common width, `[branch]` or `(detached HEAD)` suffixes, and zeros
for unborn HEADs. `--json` is exclusive with `--porcelain`/`-z`.

`worktree remove <worktree>` returns the removal record:

```jsonc
{"path": "/srv/world-2/.sekai"}
```

`path` is the absolute store location the removed worktree was keyed by,
the same identity `worktree list` reports. The positional `<worktree>` is
the store location the worktree opens (its store link file), in any
spelling `--store` accepts for it. Removal deletes that store link and the
registration row only; the world directory the worktree backs up is left
untouched (add never materialized it, so remove never deletes it). A link
that is already gone is not an error — the row is still removed, like Git
cleaning up a worktree whose directory vanished.

The refusals mirror `git worktree remove`: the store's own (main) worktree
(`'<path>' is a main worktree`) and an unregistered location (`'<path>' is
not a worktree`) fail with exit 1 and are never overridden. `-f`/`--force`
is accepted and repeatable (`-f -f`) as Git's force is, but inert: sekai
worktrees carry no dirty or locked state to override. Human output prints
`removed worktree <path>` on success.

### `config`

Get (`config <key>` or `config --get <key>`) and set (`config <key>
<value>`) return the entry:

```jsonc
{"key": "user.name", "value": "foo"}
```

A get on an unset key falls back to `--default <value>` when given;
without it the run fails with the `error` envelope (exit 1), like git.
Unset (`config <key> --unset`) returns the removed key:

```jsonc
{"key": "user.name"}
```

List (`config --list`) returns every set key as an array of entries in
canonical key order:

```jsonc
[{"key": "user.name", "value": "foo"}]
```

`--name-only` is human-only (refused with `--json`, like `--progress`);
filter names with `jq` (`.result[].key`). Keys are case-insensitive on
input and always print in their canonical lowercase spelling.

### `auth`

Login (`auth login --remote <URL> [--no-browser]`) returns the account the
device flow granted and the session's expiry:

```jsonc
{"remote": "http://localhost:8787", "display_name": "topi", "expires_at_ms": 1796688000000}
```

The one-time code and approval URL go to stderr in JSON mode, so stdout
stays exactly one document even while the flow waits. A rejected or
expired flow is a runtime error envelope (exit 1).

Status (`auth status --remote <URL>`) reads the locally stored credential
without contacting the remote:

```jsonc
{"remote": "http://localhost:8787", "display_name": "topi", "expires_at_ms": 1796688000000, "backend": "keyring"}
```

`backend` is `keyring` when the OS secret store served the credential and
`file` when it came from the owner-only fallback file. `--remote` is
required (credentials are keyed per remote and the OS keyring cannot be
enumerated), and the reported `remote` is the canonical base URL without a
trailing slash. No stored credential or one whose `expires_at_ms` has
passed is a runtime error envelope (exit 1) naming `sekai auth login`.
`status` never contacts the remote, so it cannot detect a credential
revoked server-side.

Logout (`auth logout --remote <URL>`) removes the locally stored
credential and returns the remote whose credential was removed:

```jsonc
{"remote": "http://localhost:8787"}
```

No stored credential is a runtime error envelope (exit 1). Like `status`,
`logout` never contacts the remote, so the session stays valid there until
it expires or is revoked from the account page.

### `repo`

Create (`repo create <organization/name> --remote <URL> [-d <text>]`)
returns the repository record the remote reports:

```jsonc
{"organization": "my-org", "name": "my-project", "description": "My new repository", "created": true}
```

`description` is `null` when none was given. `created` is `true` when
this run created the repository and `false` when it already existed
(idempotent, like `git init`). Create requires a credential stored by
`sekai auth login --remote <URL>` and sends it as a bearer token; a
missing or expired credential is a runtime error envelope (exit 1)
naming `sekai auth login`. An existing repository keeps its stored
description; descriptions longer than 1024 bytes are rejected with 422
`invalid_description`. A remote rejection (non-2xx) is a runtime error
envelope
carrying the remote's `{"code", "message"}` body; an address outside the
`organization/name` grammar or a remote URL that is not http(s) is a
usage error (exit 2).

List (`repo list [ORGANIZATION] --remote <URL> [-L <int>]`) returns an
array of repository summaries in the remote's listing order:

```jsonc
[{"organization": "my-org", "name": "my-project", "description": "My new repository"},
 {"organization": "my-org", "name": "my-world", "description": null}]
```

`description` is `null` when none was given. `--limit` caps the array
(default 30; `0` keeps every row), and the organization filter is
optional. Like `create`, a remote rejection is a runtime error envelope
and malformed arguments are usage errors (exit 2). The remote worker
returns stored repositories in address order, optionally filtered by
organization (ADR-0043, ADR-0044).

### `remote`

Add (`remote add <name> <organization/name> --remote <URL>`) stores a
local remote and returns the record as stored:

```jsonc
{"name": "origin", "repo": "foo/bar", "base_uri": "https://example.com"}
```

`base_uri` is the canonical server base: the normalized origin plus the
path without trailing slashes, with query and fragment removed. Adding a
name that already exists is a runtime error envelope (exit 1); a name or
address outside its grammar, or a remote URL that is not http(s), is a
usage error (exit 2). No network request is made.

List (`remote list`) returns every stored remote in name order:

```jsonc
[{"name": "Hub/main", "repo": "other/repo", "base_uri": "https://hub.example"},
 {"name": "origin", "repo": "foo/bar", "base_uri": "https://example.com"}]
```

### `clone`

`clone [OPTIONS] <REPOSITORY> [<DIRECTORY>]` clones a hosted repository
into `DIRECTORY` (default: the repository name component). `<REPOSITORY>`
is either a full repository URL
(`http(s)://<base>/v1/repos/<organization>/<name>`) or a bare
`organization/name` paired with `--remote <URL>`. The destination
directory is the world root and holds the store at `.sekai` (an explicit
non-default `--store` puts the store at that path instead). The result is
one report:

```jsonc
{
  "store": "world/.sekai",
  "world": "world",
  "remote": "origin",
  "repo": "foo/bar",
  "base_uri": "https://sekai.example",
  "branch": "refs/heads/main",
  "commit": "3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f",
  "checked_out": true,
  "files_written": 2,
  "files_deleted": 0,
  "chunks_restored": 90,
  "total_ms": 200,
  "phases": {
    "init_ms": 5,
    "remote_ms": 1,
    "fetch_ms": 120,
    "checkout_ms": 70
  }
}
```

`branch` is the full refname of the activated local branch, or `null`
for an empty remote; `commit` is its tip, or `null`. `checked_out` is
`false` with `--no-checkout` or for an empty remote, and the rebuild
counts are then zero. `--origin <name>` names the remote instead of
`origin`; `--branch <name>` selects a branch other than the remote's
active one; `--no-tags` skips tags; `--jobs` sizes the rebuild pool.
Without `--timing`, the `total_ms`/`phases` block is omitted.

### `fetch`

`fetch [OPTIONS] [REMOTE] [REFSPEC]...` downloads objects and updates the
selected remote-tracking refs from one remote (default `origin`), or one
report per registered remote with `--all`. The result is one remote
report, or an array of reports when `--all` is given:

```jsonc
{"remote": "origin",
 "refs": [{"name": "refs/remotes/origin/main",
           "commit": "3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f",
           "previous": null}],
 "pruned": [{"name": "refs/remotes/origin/old",
             "commit": "2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a"}]}
```

`refs` lists only refs whose commit changed (created or moved); `previous`
is `null` for a new ref. `pruned` lists remote-tracking refs deleted with
`--prune`. With `--dry-run` the same report describes what would change
without transferring objects or writing refs. The fields are the full
local refnames and 64-character lowercase hex commit IDs.

### `push`

`push [OPTIONS] [REMOTE] [REFSPEC]...` uploads objects and updates refs on
one remote (default `origin`). Without refspecs it pushes the current
branch to a branch of the same name. The result is one remote report:

```jsonc
{"remote": "origin",
 "refs": [{"name": "refs/heads/main",
           "commit": "3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f",
           "previous": null}],
 "deleted": [{"name": "refs/heads/old",
              "commit": "2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a"}]}
```

`refs` lists only remote refs that were created or moved; `previous` is
`null` for a new ref. `deleted` lists deleted remote refs with the commit
they named before deletion. With `--dry-run` the same report describes the
planned changes without transferring objects or moving refs. Names are full
remote refnames and commits are 64-character lowercase hex IDs. Push never
changes local branches, tags, or the world; accepted branch pushes update
`refs/remotes/<remote>/<branch>`.

## Compatibility promise

Field names and value shapes above are stable within a major release.
Additive fields may appear; existing fields keep their types. Golden
tests across `crates/cli/src/commands/` pin every envelope and payload shape
(both bare and timing-augmented); changing them requires updating both
the tests and this document.
