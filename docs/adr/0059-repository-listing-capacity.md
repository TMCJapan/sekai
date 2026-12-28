# ADR-0059: Repository capacity in the repository listing

- Status: Accepted
- Date: 2026-12-25

## Context

The organization page lists its repositories from
`GET /v1/repos?organization=<name>`, but the rows carry only address and
description. ADR-0058 introduced per-dimension payload sizes for the
repository detail page, and the organization page should show how much data
each repository holds without fetching a detail response per row or walking
snapshots per repository.

## Decision

### API

`GET /v1/repos` (unfiltered and `?organization=<name>` filtered) adds
`sizeBytes` to each repository summary:

```json
[
  {
    "organization": "my-org",
    "name": "my-project",
    "description": "My new repository",
    "sizeBytes": 12345678
  }
]
```

The value is the sum of the repository's active `refs/heads/main` snapshot
dimension sizes from ADR-0058: the stored chunk payload bytes of the
snapshot, or `0` for a repository without main commits. The listing query
joins the main ref, commit, and root tree; dimension sizes are resolved in
batched D1 calls that pack `(history_id, hash)` pairs from multiple
histories into each statement under a per-listing statement cap, reusing the
cached `dim_tree_sizes` rows and the legacy tree-walk fallback. Each legacy
history gets its own walk hash budget, while the legacy walks share a
listing-wide statement budget so their combined D1 queries cannot exhaust the
per-invocation limit. A repository whose snapshot cannot be read (invalid root
node, missing tree node, oversized legacy walk) or falls past either statement
cap reports `0` so one bad repository cannot fail the whole listing.
`POST /v1/repos` and the starred repository list on
`GET /v1/users/:id` keep their existing payloads; consumers that ignore
unknown fields are unaffected.

### Site

The organization page renders each repository row's `sizeBytes` as a
right-aligned capacity label formatted with the same binary units as the
repository Storage panel.

## Consequences

- An organization page load stays at one listing request and a bounded
  number of batched dimension-size lookups instead of one detail request per
  repository.
- An unreadable or oversized snapshot, or one reached after the listing's
  shared legacy statement budget is spent, degrades its row to `0` instead of
  turning the organization listing into a storage error.
- `sizeBytes` is derived and may count a payload shared by two regions once
  per region, matching the ADR-0058 repository total.
- The CLI `repo list` output contract is unchanged because the CLI DTO drops
  unknown response fields; only the raw HTTP listing gains `sizeBytes`.
