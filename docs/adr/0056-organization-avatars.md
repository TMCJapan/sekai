# ADR-0056: Organization avatars stored as D1 BLOBs

- Status: Accepted
- Date: 2026-12-20

## Context

Organization pages render an initial-letter mark because organizations have
no profile image, while every public member profile already carries an
avatar URL. The site needs a GitHub-shaped organization avatar that any
member of the organization can replace. Uploaded files are small, bounded
images, so they should live in the same D1 database as the rest of the
organization state rather than adding an external object-storage binding.

## Decision

### Schema

`migrations/0010_organization_avatars.sql` adds a one-to-zero-or-one table
separate from `organizations`:

```sql
CREATE TABLE organization_avatars (
    organization_id BLOB NOT NULL PRIMARY KEY
        REFERENCES organizations (id) ON DELETE CASCADE,
    content_type TEXT NOT NULL
        CHECK (content_type IN ('image/png', 'image/jpeg', 'image/gif', 'image/webp')),
    data BLOB NOT NULL
        CHECK (length(data) > 0 AND length(data) <= 2097152),
    version BLOB NOT NULL CHECK (length(version) = 16)
) STRICT;
```

Keeping the bytes off the `organizations` row means registry listings and
membership lookups never carry a multi-megabyte blob. The row cascades when
the organization is deleted. `version` is a fresh UUID v7 per upload, so
the public avatar URL gets a cache-busting `?v=` token that is unique even
after deleting and re-uploading.

### API

- `GET /v1/organizations/:name` now answers
  `{"name": "<name>", "avatarUrl": "<origin>/v1/organizations/<name>/avatar?v=<version>"}`
  when an avatar exists and `"avatarUrl": null` otherwise. The URL is
  absolute against the worker origin so split-origin deployments work.
- `GET /v1/organizations/:name/avatar` is public and returns the stored
  bytes with the stored `Content-Type`, `X-Content-Type-Options: nosniff`,
  and immutable caching (the detail URL is versioned). A missing
  organization answers `404 organization_not_found`; an organization with
  no avatar answers `404 avatar_not_found`.
- `POST /v1/organizations/:name/avatar` accepts a raw image blob with
  `Content-Type: image/png`, `image/jpeg`, `image/gif`, or `image/webp`
  (parameters and case ignored). The caller must be signed in and a member
  of the organization; every member can change the avatar. An empty body is
  `422 invalid_avatar`, a disallowed or missing media type is
  `415 unsupported_media_type`, and anything over 2 MiB is
  `413 avatar_too_large` (checked against `Content-Length` before reading
  and again against the actual body length). The response is the updated
  organization detail. SVG is excluded so stored images cannot carry
  active content.
- `DELETE /v1/organizations/:name/avatar` removes the avatar for any member
  and returns the updated detail with `avatarUrl: null`; deleting an absent
  avatar is an idempotent success.

### Site

- The public organization page and the settings header render the uploaded
  avatar (falling back to the existing initial mark when none exists).
- The general settings tab adds an avatar editor: any member can choose a
  PNG/JPEG/GIF/WebP file, client-side validates the 2 MB cap and media type,
  upload, or remove the current avatar. Success replaces the shared
  organization detail, so the header and any subsequent public page load
  show the new versioned URL.

## Consequences

- 2 MiB of image data plus metadata must fit in one D1 row; deployments
  already require D1 for all organization state, so no new binding or secret
  is introduced.
- The 2 MiB cap and media-type list are duplicated in the site's file picker
  and the worker; the worker remains authoritative and the SQLite `CHECK`
  constraints reject invalid rows at the storage boundary.
- Avatar bytes are public like the rest of the organization page. Server-side
  image transcoding, resizing, and SVG support are out of scope.
