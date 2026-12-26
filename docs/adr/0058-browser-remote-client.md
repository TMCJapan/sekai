# ADR-0058: Browser remote client over wasm

- Status: Accepted
- Date: 2026-12-26

## Context

The repository commit-history page (`/<org>/<repo>/commits/<revision>`) reads
refs and commit history from the hosted API through a hand-written
`fetch` wrapper in `site/src/commits.ts`. The CLI already talks to the same
API through the backend-neutral `sekai-remote-client` trait and the concrete
`sekai-remote-client-local` transport, which owns the ADR-0041 wire codec,
object verification, and REST validation. Duplicating those rules in
TypeScript lets the browser and CLI paths drift, and the trait has no method
for the history reads the page needs.

## Decision

### Trait history reads

`sekai-remote-client` adds validated `RepositoryRef` and
`RepositoryCommit` values and two `RemoteClient` methods:

- `list_repository_refs()` reads `GET {base}/refs` (the branches and tags
  listing with creation times).
- `list_repository_commits(revision, limit)` reads
  `GET {base}/commits?ref=<revision>&limit=<n>`, where `revision` uses the
  CLI grammar and `limit == 0` leaves the server default in place.

The existing `list_refs()` method stays the sync advertisement
(`/info/refs`) with its `active` flag; the history listing is a separate
resource.

### Shared wire validation

The ADR-0041 wire codec and validation move out of
`sekai-remote-client-local` into a `no_std` + `alloc` sibling crate,
`sekai-remote-client-wire`. It owns fetch object-stream decoding and
verification, push body encoding, ref advertisement validation, and the REST
JSON decoders for refs, commits, repository records, and error bodies. Both
transports depend on it, so the local and browser clients cannot disagree
about framing, hashes, names, or error shapes.

### Browser transport and JavaScript package

`sekai-remote-client-browser` implements `RemoteClient` for
`BrowserRemoteClient` over the browser Fetch API (`web-sys` +
`wasm-bindgen-futures`). It holds only the canonical base URL and optional
repository address; requests use `credentials: include` so the worker's
same-origin session cookie authenticates writes, and redirects are refused so
a credentialed request cannot be forwarded elsewhere. Native builds compile
with a stub transport that reports wasm is required, keeping the crate in the
workspace's ordinary lint and test runs. On wasm, the future wrapper satisfies
the trait's `Send` bound because `wasm32-unknown-unknown` is single-threaded.

On `wasm32-unknown-unknown` the crate exports a `wasm-bindgen` class and a
JavaScript package, `crates/remote-client-browser/js`
(`@sekai/remote-client-browser`), built with `wasm-bindgen --target web`. The
package exposes `createRemoteClient(baseUri, organization, name)` with
`listRefs()` and `listCommits(revision, limit)`, serializes Rust validation
results to plain JS values, and raises `RemoteClientError` carrying the HTTP
status and error code. `crates/remote-client-browser/build-wasm.sh` builds the
release wasm module and bindings into `js/generated/`, which is git-ignored;
the site's `dev` and `build` scripts run it first. The site depends on the
package through Bun's `link:` protocol so regeneration is visible without
reinstalling.

The site's `src/commits.ts` now creates a browser client per repository and
calls `listRefs()`/`listCommits()` instead of `fetch`; the revision parser and
ambiguity handling in `src/revisions.ts` remain shared TypeScript for the
commits and future tree pages.

## Consequences

- The browser page and CLI share one wire contract, including protocol/hash
  checks, tree-node/blob verification for future sync work, ref-name
  normalization, and error envelopes.
- Building the site needs the `wasm32-unknown-unknown` Rust target and
  `wasm-bindgen-cli` 0.2.130 in addition to Bun; CI installs the CLI in the
  site and worker builds, and the `wrangler` build command installs it before
  the site build.
- The site ships a wasm asset (about 0.5 MB, roughly 0.18 MB gzipped) and
  incurs a one-time wasm instantiation per page load when the history page
  first reads.
- `RemoteClient` gains two required methods; every implementation (the local
  client, the browser client, and test fakes) implements them.
- The JavaScript package currently exposes only the history reads the site
  uses; exposing fetch/push and repository management is a later additive
  change on the same crate.
