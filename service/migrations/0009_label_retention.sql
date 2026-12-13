-- Private governance bootstrap only. No role or binding is provisioned here.
CREATE SCHEMA label_governance;
REVOKE ALL ON SCHEMA label_governance FROM PUBLIC;

CREATE TABLE label_governance.bindings (
    tenant_id uuid NOT NULL,
    label_id uuid NOT NULL,
    login_oid oid NOT NULL,
    login_name name NOT NULL,
    operator_id uuid NOT NULL CHECK (operator_id <> '00000000-0000-0000-0000-000000000000'),
    enabled boolean NOT NULL DEFAULT false,
    PRIMARY KEY (tenant_id, label_id, login_oid),
    UNIQUE (tenant_id, label_id, login_name),
    FOREIGN KEY (tenant_id, label_id) REFERENCES public.release_labels
);
REVOKE ALL ON label_governance.bindings FROM PUBLIC;

CREATE UNIQUE INDEX label_retention_request ON public.audit
    (tenant_id, object_id, (details->>'request_id'))
    WHERE action = 'label_retention_changed' AND site_id IS NULL;

-- Runtime principals can append ordinary audit events. Reserve this action
-- for the policy routine's private owner, not the invoking runtime identity.
CREATE FUNCTION label_governance.guard_event() RETURNS trigger
LANGUAGE plpgsql SECURITY INVOKER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF TG_OP <> 'INSERT' AND OLD.action = 'label_retention_changed' THEN
        RAISE EXCEPTION 'immutable policy event' USING ERRCODE = '42501';
    END IF;
    IF TG_OP = 'DELETE' THEN RETURN OLD; END IF;
    IF NEW.action <> 'label_retention_changed' THEN RETURN NEW; END IF;
    IF TG_OP <> 'INSERT' OR current_user <> pg_get_userbyid(
           (SELECT proowner FROM pg_proc WHERE oid = 'label_governance.guard_event()'::regprocedure)
       ) THEN
        RAISE EXCEPTION 'reserved policy event' USING ERRCODE = '42501';
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER guard_retention_event BEFORE INSERT OR UPDATE OR DELETE ON public.audit
    FOR EACH ROW EXECUTE FUNCTION label_governance.guard_event();

CREATE FUNCTION label_governance.authorize(t uuid, l uuid, writing boolean) RETURNS uuid
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    actor uuid;
    lock_key bigint := hashtextextended('release/' || t::text || '/' || l::text, 56);
BEGIN
    -- A stale repeatable-read snapshot must not resurrect a revoked binding.
    IF current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'use a fresh read committed transaction' USING ERRCODE = '25000';
    END IF;
    PERFORM pg_advisory_xact_lock_shared(48173905);
    IF writing THEN
        PERFORM pg_advisory_xact_lock(lock_key);
    ELSE
        PERFORM pg_advisory_xact_lock_shared(lock_key);
    END IF;
    SELECT b.operator_id INTO actor
    FROM label_governance.bindings b
    JOIN pg_roles r ON r.oid = b.login_oid AND r.rolname = b.login_name
    JOIN public.tenants a ON a.id = b.tenant_id
    WHERE b.tenant_id = t AND b.label_id = l AND b.enabled AND a.controlled_releases
      AND r.rolcanlogin AND r.rolname = session_user
    FOR SHARE OF b, a;
    IF actor IS NULL THEN
        RAISE EXCEPTION 'policy access denied' USING ERRCODE = '42501';
    END IF;
    RETURN actor;
END
$$;

CREATE FUNCTION label_governance.read_policy(t uuid, l uuid) RETURNS jsonb
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    result jsonb;
BEGIN
    PERFORM label_governance.authorize(t, l, false);
    -- A revision may be shared across labels. Count all dependent jobs
    -- conservatively, without exposing their records, routes or payloads.
    WITH versions AS (
        SELECT v.revision_id FROM public.release_versions v WHERE v.tenant_id=t AND v.label_id=l
    ), jobs AS (
        SELECT j.id FROM public.jobs j JOIN versions v USING (revision_id) WHERE j.tenant_id=t
    )
    SELECT jsonb_build_object(
        'tenant_id', t, 'label_id', l,
        'policy', jsonb_build_object('retain_history', x.retain_history, 'allow_reprint', x.allow_reprint),
        'export_id', (SELECT export_id FROM public.audit
            WHERE tenant_id=t AND object_id=l AND site_id IS NULL AND action='label_retention_changed'
            ORDER BY id DESC LIMIT 1),
        'dependencies', jsonb_build_object(
            'versions', (SELECT count(*) FROM versions),
            'publications', (SELECT count(*) FROM public.retained_publications WHERE tenant_id=t AND label_id=l),
            'signatures', (SELECT count(*) FROM public.release_approval_signatures WHERE tenant_id=t AND label_id=l),
            'jobs', (SELECT count(*) FROM jobs),
            'reprints', (SELECT count(*) FROM public.historical_reprints WHERE job_id IN (SELECT id FROM jobs)),
            'serials', (SELECT count(*) FROM public.production_serials WHERE job_id IN (SELECT id FROM jobs)),
            'unresolved_attempts', (SELECT count(*) FROM public.attempts a LEFT JOIN public.receipts r ON r.attempt_id=a.id
                WHERE a.tenant_id=t AND a.job_id IN (SELECT id FROM jobs)
                  AND (r.attempt_id IS NULL OR (r.outcome = 'uncertain' AND NOT EXISTS (
                      SELECT FROM public.current_dispositions d
                      WHERE (d.tenant_id,d.site_id,d.job_id,d.attempt_id) = (a.tenant_id,a.site_id,a.job_id,a.id)
                        AND d.finding IN ('confirmed_output','confirmed_no_output')
                  )))),
            'restore_holds', (SELECT count(*) FROM public.restore_job_holds WHERE job_id IN (SELECT id FROM jobs))
        )
    ) INTO STRICT result FROM public.release_labels x WHERE x.tenant_id=t AND x.id=l;
    RETURN result;
END
$$;

CREATE FUNCTION label_governance.change_policy(
    t uuid, l uuid, request_id uuid, previous_export_id uuid,
    expected_history boolean, expected_reprint boolean,
    new_history boolean, new_reprint boolean, reason text
) RETURNS jsonb
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    actor uuid;
    prior public.audit%ROWTYPE;
    event jsonb;
    current_id uuid;
    history boolean;
    reprint boolean;
BEGIN
    actor := label_governance.authorize(t, l, true);
    IF request_id IS NULL OR request_id = '00000000-0000-0000-0000-000000000000'
       OR reason IS NULL OR reason !~ '[^[:space:]]' OR char_length(reason)>1000
       OR expected_history IS NULL OR expected_reprint IS NULL
       OR new_history IS NULL OR new_reprint IS NULL THEN
        RAISE EXCEPTION 'invalid policy request' USING ERRCODE = '22023';
    END IF;
    event := jsonb_build_object(
        'request_id', request_id, 'reason', reason, 'previous_export_id', previous_export_id,
        'old', jsonb_build_object('retain_history', expected_history, 'allow_reprint', expected_reprint),
        'new', jsonb_build_object('retain_history', new_history, 'allow_reprint', new_reprint));
    SELECT * INTO prior FROM public.audit
    WHERE tenant_id=t AND object_id=l AND site_id IS NULL AND action='label_retention_changed'
      AND details->>'request_id'=request_id::text;
    IF FOUND THEN
        IF prior.subject <> actor OR prior.details IS DISTINCT FROM event THEN
            RAISE EXCEPTION 'conflicting policy request' USING ERRCODE = '23505';
        END IF;
        RETURN jsonb_build_object('changed', false, 'replayed', true, 'export_id', prior.export_id);
    END IF;
    IF NOT EXISTS (SELECT FROM public.print_grants WHERE singleton AND NOT restoring) THEN
        RAISE EXCEPTION 'restore in progress' USING ERRCODE = '55000';
    END IF;
    SELECT retain_history, allow_reprint INTO STRICT history, reprint
    FROM public.release_labels WHERE tenant_id=t AND id=l FOR UPDATE;
    SELECT export_id INTO current_id FROM public.audit
    WHERE tenant_id=t AND object_id=l AND site_id IS NULL AND action='label_retention_changed'
    ORDER BY id DESC LIMIT 1;
    IF current_id IS DISTINCT FROM previous_export_id OR
       (history, reprint) <> (expected_history, expected_reprint) THEN
        RAISE EXCEPTION 'stale policy; read again' USING ERRCODE = '40001';
    END IF;
    IF (history, reprint) = (new_history, new_reprint) THEN
        RETURN jsonb_build_object('changed', false, 'replayed', false, 'export_id', current_id);
    END IF;
    UPDATE public.release_labels SET retain_history=new_history, allow_reprint=new_reprint
    WHERE tenant_id=t AND id=l;
    INSERT INTO public.audit(tenant_id, site_id, subject, action, object_id, details, recorded_at)
    VALUES (t, NULL, actor, 'label_retention_changed', l, event, clock_timestamp())
    RETURNING export_id INTO current_id;
    RETURN jsonb_build_object('changed', true, 'replayed', false, 'export_id', current_id);
END
$$;
REVOKE ALL ON ALL FUNCTIONS IN SCHEMA label_governance FROM PUBLIC;
