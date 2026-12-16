-- Inline analysis is an independent, opt-in work role. Preserve every grant;
-- neither publishing nor operating implies permission to analyze a design.
ALTER TABLE public.memberships
    DROP CONSTRAINT memberships_role_check,
    ADD CONSTRAINT memberships_role_check CHECK (
        role IN ('publish', 'operate', 'analyze', 'identity_admin', 'audit_site', 'audit_tenant')
    );
