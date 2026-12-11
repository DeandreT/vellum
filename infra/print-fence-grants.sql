-- Run as the private database administrator after the service migration.
-- psql -v fence_role=<separately provisioned password or Entra principal> -f infra/print-fence-grants.sql
BEGIN;
GRANT CONNECT ON DATABASE vellum TO :"fence_role";
GRANT USAGE ON SCHEMA public TO :"fence_role";
GRANT SELECT, UPDATE (epoch, enabled, restoring) ON public.print_grants TO :"fence_role";
GRANT SELECT (id) ON public.attempts TO :"fence_role";
GRANT SELECT (attempt_id) ON public.receipts TO :"fence_role";
\if :{?restore_checks}
  \if :restore_checks
    GRANT SELECT ON public.restore_epochs, public.restore_job_holds, public.restore_recoveries TO :"fence_role";
    GRANT SELECT (id) ON public.jobs TO :"fence_role";
    GRANT SELECT (job_id) ON public.attempts TO :"fence_role";
  \endif
\endif
COMMIT;
