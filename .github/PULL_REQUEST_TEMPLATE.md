## What changed

<!-- One paragraph: behavior change, not file list. -->

## Affected crates

<!-- e.g. `core`, `storage`, `anvil`. -->

- [ ] `util`, `core`, `anvil`, `world`, `storage`, `remote-client`, and `remote-client-wire` remain `no_std`
- [ ] No storage schema change (or: `STORE_VERSION` bumped, see below)
- [ ] JSON output unchanged (or: golden tests + `docs/json.md` updated together)

## Safety invariants

<!-- See CONTRIBUTING.md "Safety invariants". Confirm they hold, or explain the exception. -->

- [ ] Invariants hold (or: exception explained below)

## Verification

<!-- Paste or link: fmt, clippy (incl. thumbv7m/wasm when util/core/anvil/world/storage/remote-client/app touched), tests.
      For perf-labeled or hot-path changes, paste the affected command's
      `--timing` before/after (release build). -->

```text
typos
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p sekai-util -p sekai-anvil -p sekai-core -p sekai-world -p sekai-storage -p sekai-remote-client -p sekai-remote-client-wire -p sekai-app --target thumbv7m-none-eabi -- -D warnings
cargo clippy -p sekai-util -p sekai-anvil -p sekai-core -p sekai-world -p sekai-storage -p sekai-remote-client -p sekai-remote-client-wire -p sekai-app -p sekai-remote-client-browser --target wasm32-unknown-unknown --no-default-features -- -D warnings
cargo hack --each-feature clippy --workspace --all-targets -- -D warnings
cargo hack --each-feature nextest run --workspace --all-targets
cargo deny check
cargo machete
```

## Schema change (when applicable)

<!-- Old version rejected or migrated? Which test pins the version gate? -->

<!--
To skip the automated AI review for this pull request, add a line with
`skip review` in square brackets anywhere in this description. (Written this
way so the template itself does not skip every review.)
-->
