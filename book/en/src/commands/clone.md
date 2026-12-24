# Clone

```sh
# Clone a hosted repository into ./my-world
sekai clone https://sekai.example/v1/repos/my-org/my-world

# Choose the destination directory and local branch
sekai clone https://sekai.example/v1/repos/my-org/my-world ./my-world --branch dev

# Prepare the store and refs without rebuilding the world
sekai clone https://sekai.example/v1/repos/my-org/my-world --no-checkout
```

`sekai clone` clones a hosted repository like `git clone`: it initializes
the store, registers the remote (default `origin`), fetches the remote's
refs, activates the remote's active branch (or `--branch <name>`) as a
local branch, and rebuilds the world from its tip. The destination
directory is the world root and contains the store at `.sekai`, so from
inside it `sekai log`, `sekai status .`, and `sekai commit .` work without
`--store`.

The repository is named by its URL
`http(s)://<base>/v1/repos/<organization>/<name>`. A bare
`organization/name` is accepted with `--remote <base>`. Without
`<directory>`, the repository name component is used.

## Options

- `-b`, `--branch <name>`: check out this branch instead of the remote's
  active branch.
- `-o`, `--origin <name>`: register the remote under this name instead of
  `origin`.
- `-n`, `--no-checkout`: initialize the store, remote, refs, and HEAD
  without rebuilding world files.
- `--no-tags`: skip fetching tags.
- `-j`, `--jobs <n>`: rebuild worker count (`0` means one per CPU).
- `-q`, `--quiet`: suppress human output.
- `-v`, `--verbose`: also list fetched refs already up to date.
- `--json`, `--timing`, `--progress`: standard report options; the JSON
  payload is described in `docs/json.md`.

Cloning refuses a destination that already exists and is not an empty
directory, and removes a destination it created if a later step fails.
A stored credential for the remote is sent as a bearer token, as with
`sekai fetch`.
