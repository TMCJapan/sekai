-- Account schema for the static site's `/api/auth` endpoints.
--
-- A user is separate from the credentials used to reach it: several provider
-- identities can point at one user, and every browser gets its own revocable
-- session row.

CREATE TABLE users (
  id BLOB NOT NULL PRIMARY KEY CHECK (length(id) = 16),
  -- Cached presentation profile; the source of truth stays in identities.
  display_name TEXT NOT NULL,
  avatar_url TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
) STRICT;

CREATE TABLE identities (
  id BLOB NOT NULL PRIMARY KEY CHECK (length(id) = 16),
  user_id BLOB NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  provider TEXT NOT NULL,
  provider_user_id TEXT NOT NULL,
  username TEXT,
  display_name TEXT,
  email TEXT,
  email_verified INTEGER NOT NULL DEFAULT 0,
  avatar_url TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  UNIQUE (provider, provider_user_id)
) STRICT;

CREATE INDEX identities_user_id_idx ON identities (user_id);

CREATE TABLE sessions (
  id BLOB NOT NULL PRIMARY KEY CHECK (length(id) = 16),
  -- Only the SHA-256 hash of the cookie token is stored, never the token.
  token_hash BLOB NOT NULL UNIQUE CHECK (length(token_hash) = 32),
  user_id BLOB NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  created_at INTEGER NOT NULL,
  last_seen_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  user_agent TEXT
) STRICT;

CREATE INDEX sessions_user_id_idx ON sessions (user_id);
CREATE INDEX sessions_expires_at_idx ON sessions (expires_at);

CREATE TABLE auth_flows (
  state_hash BLOB NOT NULL UNIQUE CHECK (length(state_hash) = 32),
  provider TEXT NOT NULL,
  code_verifier TEXT NOT NULL,
  redirect_uri TEXT NOT NULL,
  mode TEXT NOT NULL DEFAULT 'login',
  link_user_id BLOB REFERENCES users (id) ON DELETE CASCADE,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  CHECK (mode IN ('login', 'link')),
  CHECK ((mode = 'link') = (link_user_id IS NOT NULL))
) STRICT;

CREATE INDEX auth_flows_expires_at_idx ON auth_flows (expires_at);
