ALTER TABLE release_labels
    ADD COLUMN require_signed_approval boolean NOT NULL DEFAULT false;

-- Bootstrap belongs to release governance. Keys are immutable and are
-- permanently ineligible for new signatures once revoked.
CREATE TABLE release_approval_keys (
    tenant_id uuid NOT NULL REFERENCES tenants,
    id uuid NOT NULL,
    subject uuid NOT NULL,
    public_key bytea NOT NULL CHECK (octet_length(public_key) = 32),
    revoked_at timestamptz,
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, id, subject),
    UNIQUE (tenant_id, public_key)
);

CREATE FUNCTION release_approval_key_lock(tenant uuid, key_id uuid) RETURNS bigint
    LANGUAGE sql IMMUTABLE PARALLEL SAFE
    RETURN hashtextextended('release-approval-key/' || tenant::text || '/' || key_id::text, 5607);

CREATE FUNCTION fence_release_approval_key_revocation() RETURNS trigger
    LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.tenant_id, NEW.id, NEW.subject, NEW.public_key)
           IS DISTINCT FROM (OLD.tenant_id, OLD.id, OLD.subject, OLD.public_key)
        OR OLD.revoked_at IS NOT NULL
        OR NEW.revoked_at IS NULL
        OR NEW.revoked_at > clock_timestamp()
    THEN
        RAISE EXCEPTION 'an approval key may only be revoked once';
    END IF;
    PERFORM pg_advisory_xact_lock(release_approval_key_lock(OLD.tenant_id, OLD.id));
    RETURN NEW;
END;
$$;

CREATE TRIGGER release_approval_key_revocation
    BEFORE UPDATE ON release_approval_keys
    FOR EACH ROW EXECUTE FUNCTION fence_release_approval_key_revocation();

CREATE TABLE release_approval_challenges (
    id uuid PRIMARY KEY,
    tenant_id uuid NOT NULL,
    label_id uuid NOT NULL,
    subject uuid NOT NULL,
    key_id uuid NOT NULL,
    issued_at timestamptz NOT NULL,
    expires_at timestamptz NOT NULL CHECK (expires_at > issued_at),
    transcript text NOT NULL CHECK (octet_length(transcript) BETWEEN 1 AND 8192),
    UNIQUE (tenant_id, label_id, id),
    FOREIGN KEY (tenant_id, label_id) REFERENCES release_labels,
    FOREIGN KEY (tenant_id, key_id, subject) REFERENCES release_approval_keys (tenant_id, id, subject)
);
CREATE INDEX release_approval_challenges_expiry ON release_approval_challenges (expires_at);

-- An INSERT consumes the challenge and links its immutable transcript and
-- key to the exact existing approval event. Runtime roles cannot amend it.
CREATE TABLE release_approval_signatures (
    tenant_id uuid NOT NULL,
    label_id uuid NOT NULL,
    approval_generation bigint NOT NULL,
    challenge_id uuid NOT NULL UNIQUE,
    signature bytea NOT NULL CHECK (octet_length(signature) = 64),
    signed_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, label_id, approval_generation),
    FOREIGN KEY (tenant_id, label_id, approval_generation) REFERENCES release_events,
    FOREIGN KEY (tenant_id, label_id, challenge_id)
        REFERENCES release_approval_challenges (tenant_id, label_id, id)
);
