# Fetch

```sh
# Fetch every ref from `origin` into its remote-tracking refs
sekai fetch

# Fetch one branch from a registered remote
sekai fetch upstream main

# Map a remote branch onto a custom remote-tracking ref, forcing rewinds
sekai fetch upstream +feature/nightly:refs/remotes/upstream/nightly

# Fetch every registered remote and delete stale remote-tracking refs
sekai fetch --all --prune

# Report what would change without downloading objects or writing refs
sekai fetch --dry-run
```

`sekai fetch` downloads missing objects and updates the selected
remote-tracking refs (and tags when selected) from a remote registered
with `sekai remote add`, like `git fetch`. Local branches, `HEAD`, and the
world are never modified. Use a fetched ref explicitly, for example
`sekai checkout ./world origin/main` or `sekai log origin/main`.

The store must already exist (`sekai init`), and the remote must be
registered first:

```sh
sekai remote add origin my-org/my-world --remote https://sekai.example
```

A bare `sekai fetch` uses the remote named `origin`.

## Selecting refs

Positional arguments are `[REMOTE] [REFSPEC]...`.

- Without refspecs, every ref advertised by the remote is selected.
  Branches are stored under `refs/remotes/<remote>/<branch>`; tags are
  stored under `refs/tags/<tag>`.
- `--tags` adds every advertised tag even when explicit refspecs are
  given. `--no-tags` skips tags. The two flags conflict.
- `--all` fetches every registered remote in name order and cannot be
  combined with a remote positional or refspecs. If one remote fails, the
  remaining remotes are still attempted; human output still prints the
  successful reports, and the command exits non-zero after the loop.
- A refspec is `[+]<source>[:<destination>]`. `<source>` is a ref name,
  short or qualified (`main`, `refs/heads/main`, `origin/main`).
  `<destination>`, when present, must be a fully qualified remote-tracking
  ref under `refs/remotes/` (`refs/remotes/<remote>/<name>`); `fetch` never
  moves local branches or tags.
  - `<source>` is matched against the remote advertisement; a missing
    source is an error (`couldn't find remote ref ...`), and a short name
    matching more than one advertised ref is an ambiguity error.
  - Without a destination, a branch maps to
    `refs/remotes/<remote>/<branch>` and a tag maps to `refs/tags/<tag>`.
  - A leading `+` forces that ref's destination update even when it is not
    a fast-forward.
  - Git's glob refspecs, negative refspecs, and object-ID sources are not
    supported; they are usage errors.

## Update rules and flags

- **Fast-forward only by default.** Moving an existing remote-tracking
  ref requires the old commit to be an ancestor of the new commit.
  `--force` (or a leading `+` on one refspec) allows a non-fast-forward
  update. Replacing an existing tag with a different commit also requires
  `--force`.
- **`--prune` (`-p`)** deletes local remote-tracking branch refs under
  this remote that the remote no longer advertises. Tags and local
  branches are not pruned.
- **`--dry-run`** reads the remote advertisement and reports planned ref
  updates and prunes without downloading objects or writing refs to the
  store. A fast-forward check that needs a target commit not stored
  locally fails instead of being reported as valid.
- **`--quiet` (`-q`)** suppresses per-ref human output. It conflicts with
  `--verbose` and `--json`.
- **`--verbose` (`-v`)** also lists refs that were already up to date.
- **`--json`** emits the standard envelope. The result is one remote
  report object, or an array of reports with `--all`:

  ```jsonc
  {
    "remote": "origin",
    "refs": [{
      "name": "refs/remotes/origin/main",
      "commit": "3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f",
      "previous": null
    }],
    "pruned": [{
      "name": "refs/remotes/origin/old",
      "commit": "2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a"
    }]
  }
  ```

  `refs` contains only created or moved refs; `previous` is `null` for a
  new ref. `pruned` contains deleted remote-tracking refs. With
  `--dry-run` the same report describes the planned changes.

## Protocol and safety

Fetch talks to the sekai remote HTTP API (ADR-0041):

1. `GET <base>/v1/repos/<organization>/<name>/info/refs` returns the
   advertisement of the remote's refs. The client requires protocol `2`
   and the `blake3-256` hash algorithm when those fields are present.
2. When a selected target commit is not already local,
   `POST <base>/v1/repos/<organization>/<name>/fetch` sends
   `{"want": [...], "have": [...]}`. `want` holds only missing target
   commits; `have` holds local ref targets and graph tips, whose closures
   cover local history. The response is one typed binary object stream.
   The hosted endpoint caps one response at 32 MiB and each commit closure
   walk at 100,000 commits with no pagination or resume yet; a larger closure
   fails with `413 response_too_large`.

Every received object is verified before it can be referenced:

- commit records must hash to their content-addressed ID;
- root, dimension, and region tree nodes must match their canonical
  encoding and hash;
- blobs must decode and normalize to their chunk hash (the same rule as
  ingest; there is no raw-byte fallback).

The full tree and blob closure of received commits is checked before
metadata is written. Only objects reachable from the fetched commits are
persisted; unreachable records in a response are discarded. Blobs are made
durable in CAS before `receive_objects` stores received trees and commits
detached from `HEAD`; only after that are the selected refs created, moved,
or pruned. A failed
transfer never moves a ref, though append-only CAS/tree/commit writes may
leave unreferenced orphan objects. Re-running fetch is idempotent.

If a stored, unexpired credential exists for the server, fetch sends it
as a bearer token; otherwise the request is anonymous. Remote rejections
are reported with their HTTP status plus the remote's `code` and
`message`.

## Human output

By default a fetch that changes refs prints the source repository once,
then one line per created, updated, or deleted ref:

```text
From https://sekai.example/v1/repos/my-org/my-world
 * [new branch]      main -> origin/main
   abc1234..def5678  feature -> origin/feature
 - [deleted]         (none) -> origin/old
```

With `--verbose`, up-to-date selected refs also appear as
` = [up to date]`. With `--dry-run`, the header is prefixed with
`(dry run)`. With `--quiet` no successful output is printed.
