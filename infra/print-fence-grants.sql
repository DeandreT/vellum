-- Run as the private database administrator after the service migration.
-- psql -v fence_role=<separately provisioned password or Entra principal> -f infra/print-fence-grants.sql
BEGIN;
GRANT CONNECT ON DATABASE vellum TO :"fence_role";
GRANT USAGE ON SCHEMA public TO :"fence_role";
GRANT SELECT, UPDATE (epoch, enabled) ON public.print_grants TO :"fence_role";
GRANT SELECT (id) ON public.attempts TO :"fence_role";
GRANT SELECT (attempt_id) ON public.receipts TO :"fence_role";
COMMIT;
