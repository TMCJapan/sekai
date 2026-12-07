-- Device authorization flow for `sekai auth login`: the CLI starts a flow,
-- the user approves it in the browser while signed in, and the CLI polls
-- for a session token.
--
-- The device code is a bearer secret held only by the CLI; D1 stores its
-- SHA-256 hash, like session tokens. The user code is the short pairing
-- string shown in the terminal and carried (or typed) in the browser;
-- approval binds the flow to the approving account, and the token endpoint
-- consumes the flow single-use.
--
-- auth_flows.next_path: optional site-relative path the OAuth callback
-- redirects to after a login, so the device page survives the provider
-- round trip. NULL keeps the default /account redirect.

ALTER TABLE auth_flows ADD COLUMN next_path TEXT;

CREATE TABLE device_flows (
  device_code_hash BLOB NOT NULL UNIQUE CHECK (length(device_code_hash) = 32),
  user_code TEXT NOT NULL UNIQUE,
  client TEXT,
  -- NULL while pending; approval sets the approving account.
  user_id BLOB REFERENCES users (id) ON DELETE CASCADE,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL
) STRICT;

CREATE INDEX device_flows_expires_at_idx ON device_flows (expires_at);
