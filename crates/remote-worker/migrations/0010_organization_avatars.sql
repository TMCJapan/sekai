-- Organization avatars are uploaded images stored as BLOBs in D1.
--
-- A separate one-to-zero-or-one table keeps the image bytes out of the
-- organizations row, so organization lookups and the repository registry
-- never carry a multi-megabyte blob. The row cascades with the organization;
-- `version` is regenerated on every upload so the public avatar URL can carry
-- a cache-busting query token and be cached as immutable.
--
-- Accepted media types and the 2 MiB cap are mirrored in the worker handler
-- (and the site's file picker) so invalid uploads fail closed at every layer.

CREATE TABLE organization_avatars (
    organization_id BLOB NOT NULL PRIMARY KEY
        REFERENCES organizations (id) ON DELETE CASCADE,
    content_type TEXT NOT NULL
        CHECK (content_type IN ('image/png', 'image/jpeg', 'image/gif', 'image/webp')),
    data BLOB NOT NULL
        CHECK (length(data) > 0 AND length(data) <= 2097152),
    version BLOB NOT NULL CHECK (length(version) = 16)
) STRICT;
