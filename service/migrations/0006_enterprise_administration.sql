ALTER TABLE memberships DROP CONSTRAINT memberships_role_check;
ALTER TABLE memberships ADD CHECK (
    role IN ('publish', 'operate', 'identity_admin', 'audit_site', 'audit_tenant')
);

-- An audit grant never conveys operation rights at the site.
CREATE TABLE site_auditors (
    tenant_id uuid NOT NULL,
    site_id uuid NOT NULL,
    subject uuid NOT NULL,
    role text GENERATED ALWAYS AS ('audit_site'::text) STORED,
    PRIMARY KEY (tenant_id, site_id, subject),
    FOREIGN KEY (tenant_id, site_id) REFERENCES sites,
    FOREIGN KEY (tenant_id, subject, role) REFERENCES memberships ON DELETE CASCADE
);

ALTER TABLE audit
    ADD COLUMN details jsonb,
    ADD COLUMN export_id uuid NOT NULL DEFAULT gen_random_uuid();
CREATE INDEX audit_export_scope ON audit (tenant_id, site_id, recorded_at, export_id);
