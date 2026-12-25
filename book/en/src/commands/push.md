# Push

```sh
# Push the current branch to `origin`
sekai push

# Push a local branch to a differently named remote branch
sekai push origin feature/nightly:nightly

# Forced rewind of an existing remote branch
sekai push --force origin old:main

# Delete a remote branch (the active branch cannot be deleted)
sekai push origin --delete old

# Push every local branch and tag
sekai push --all --tags

# Report planned ref updates without uploading objects
sekai push --dry-run
```

`sekai push` uploads the objects local refs need and updates remote refs on
a remote registered with `sekai remote add`, like `git push`. The world is
never modified, and local branches and tags are never moved. A bare
`sekai push` pushes the current branch to a branch of the same name on
`origin`.

The store must already exist (`sekai init`) and hold a commit, and the
remote must be registered first:

```sh
sekai remote add origin my-org/my-world --remote https://sekai.example
```

## Selecting refs

Positional arguments are `[REMOTE] [REFSPEC]...`.

- Without refspecs, the current branch is pushed to the same branch name on
  the remote. A detached HEAD requires an explicit refspec.
- `--all` pushes every local branch. It cannot be combined with refspecs or
  `--delete`.
- `--tags` pushes every local tag in addition to any refspecs (or on its
  own). `--all --tags` pushes both.
- `--delete` interprets the positional values as remote ref names to
  delete. The active ref (`refs/heads/main`) is never deleted.
- A refspec is `[+][<source>][:<destination>]`.
  - `<source>` is a local revision: `HEAD`, `@`, a full or abbreviated
    commit ID, or a local ref name, optionally followed by one `~<n>`. A
    short name matching more than one local ref is an ambiguity error.
  - An omitted destination uses the source ref's own branch or tag name.
    An explicit destination may be short (`feature` defaults to a branch
    unless the source is a tag) or qualified (`refs/heads/main`,
    `refs/tags/v1`).
  - `:<destination>` deletes a remote ref without pushing anything.
  - A leading `+` forces that ref's update even when it would not
    fast-forward.
  - Git's glob refspecs, negative refspecs, and object-ID destinations are
    not supported; they are usage errors.

## Update rules and flags

- **Fast-forward only by default.** Moving an existing branch requires the
  remote's current commit to be an ancestor of the pushed commit.
  `--force` (or a leading `+` on one refspec) allows rewinds and
  non-fast-forward moves. Replacing an existing tag with a different commit
  also requires `--force`.
- **Compare-and-swap.** The push sends the commit the remote ref must
  currently name (or `null` when absent). If another push moved the ref in
  between, the server rejects the whole push with HTTP 409 and changes no
  ref.
- **Atomic.** The server verifies every uploaded object and applies all
  ref moves in one transaction. A rejected push changes no ref. Objects are
  content-addressed, so retrying an interrupted push is idempotent.
- **`--dry-run` (`-n`)** reads the remote advertisement and reports planned
  ref updates without uploading objects, sending a push request, or moving
  local remote-tracking refs. Fast-forward checks that cannot be verified
  locally fail loudly.
- **`--quiet` (`-q`)** suppresses per-ref human output. It conflicts with
  `--verbose` and `--json`.
- **`--verbose` (`-v`)** also lists selected refs that are already up to
  date.
- **`--json`** emits the standard envelope:

  ```jsonc
  {
    "remote": "origin",
    "refs": [{
      "name": "refs/heads/main",
      "commit": "3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f",
      "previous": null
    }],
    "deleted": [{
      "name": "refs/heads/old",
      "commit": "2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a"
    }]
  }
  ```

  `refs` contains only created or moved remote refs; `previous` is `null`
  for a new ref. `deleted` contains deleted remote refs with the commit
  they named before deletion. With `--dry-run` the same report describes
  the planned changes.

## Protocol and safety

Push talks to the sekai remote HTTP API (ADR-0041):

1. `GET <base>/v1/repos/<organization>/<name>/info/refs` returns the
   remote's refs. Push compares them with the selected local refs and
   plans the compare-and-swap commands.
2. `POST <base>/v1/repos/<organization>/<name>/push` sends one typed binary
   object stream: a `commands` record (JSON ref updates) followed by the
   blobs, tree nodes, and commits the new tips need. The server verifies
   every object before applying anything.

Every uploaded blob is decoded and normalized to its chunk hash (the same
ingest rule; there is no raw-byte fallback). Tree nodes must match their
canonical encoding and hash, and commits must hash to their content-addressed
ID. The client uploads the closure of the new tips minus what the remote's
advertised tips and the local remote-tracking refs for that remote already
cover; the server deduplicates by content hash anyway.

After an accepted push, branch destinations update
`refs/remotes/<remote>/<branch>` locally, and branch deletions remove that
remote-tracking ref. Tags and local branches are not changed. Push requires
a stored, unexpired credential for the server (like `repo create`) and sends
it as a bearer token; a missing or expired credential fails before the push
request is sent. Remote rejections are reported with their HTTP status plus
the remote's `code` and `message`.

## Human output

By default a push that changes refs prints the destination repository once,
then one line per created, updated, or deleted ref:

```text
To https://sekai.example/v1/repos/my-org/my-world
 * [new branch]      main -> main
   abc1234..def5678  feature -> feature
 - [deleted]         old
```

When nothing changed it prints `Everything up-to-date`. With `--verbose`,
up-to-date selected refs also appear as ` = [up to date]`. With `--dry-run`,
the header is prefixed with `(dry run)`. With `--quiet` no successful output
is printed.
