# sekai-remote-client-browser

Browser transport for the `sekai-remote-client` boundary. The crate implements
`RemoteClient` for `BrowserRemoteClient` over the browser Fetch API and shares
the ADR-0041 wire codec and validation with the native local client through
`sekai-remote-client-wire`.

On `wasm32-unknown-unknown` it also exports a `wasm-bindgen` class, packaged
for the site as `js/` (`@sekai/remote-client-browser`). The package exposes
`createRemoteClient(baseUri, organization, name)` with `listRefs()` and
`listCommits(revision, limit)` methods, and throws `RemoteClientError` values
carrying the HTTP status and error code.

## Building the JavaScript package

Prerequisites:

- Rust with the `wasm32-unknown-unknown` target (pinned in
  `rust-toolchain.toml`)
- `wasm-bindgen-cli` 0.2.130, matching the pinned `wasm-bindgen` crate:
  `cargo install --locked wasm-bindgen-cli --version 0.2.130`

```sh
bash crates/remote-client-browser/build-wasm.sh
```

The script builds the crate in release mode and writes the generated
bindings and wasm binary to `js/generated/`, which is git-ignored. The site's
`bun run build` and `bun run dev` run the script before Vite starts.
