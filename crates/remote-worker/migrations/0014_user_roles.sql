-- Account roles granted by an administrator. A user may hold several roles;
-- the composite primary key keeps one grant per (user, role). Deleting the
-- granted account clears its grants; deleting the granter keeps the grants
-- and clears `granted_by` so the audit trail survives.

CREATE TABLE user_roles (
  user_id BLOB NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  role TEXT NOT NULL,
  granted_by BLOB REFERENCES users (id) ON DELETE SET NULL,
  granted_at INTEGER NOT NULL,
  reason TEXT,
  PRIMARY KEY (user_id, role)
) STRICT;

-- The admin account listing pages `users` in (display_name, id) order; without
-- this index each page sorts the whole table.
CREATE INDEX users_display_name_id_idx ON users (display_name, id);
