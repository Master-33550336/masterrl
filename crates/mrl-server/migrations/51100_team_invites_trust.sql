-- Doc 23 §2.2: an invite may be bound to one email, and owners can list and withdraw it.
ALTER TABLE team_invites ADD COLUMN email text, ADD COLUMN role text;
-- Doc 23 §2.3, §5: team addresses this desktop's owner confirmed to send their sign-in to.
CREATE TABLE team_trusted_cores (
  address text PRIMARY KEY,
  trusted_by uuid NOT NULL REFERENCES users,
  created_at timestamptz NOT NULL DEFAULT now()
);
