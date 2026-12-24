-- Account roles granted by an administrator. A user may hold several roles;
-- the composite primary key keeps one grant per (user, role), and deleting the
-- account clears its grants.

CREATE TABLE user_roles (
  user_id BLOB NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  role TEXT NOT NULL,
  granted_by BLOB REFERENCES users (id),
  granted_at INTEGER NOT NULL,
  reason TEXT,
  PRIMARY KEY (user_id, role)
) STRICT;
