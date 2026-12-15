# Vellum on Azure Container Apps

This is the Azure deployment lane. A single approved region hosts a Consumption workload-profiles environment, a same-origin API and WASM studio, a separate HTTPS agent endpoint, and an ingress-disabled worker with one replica. A private PostgreSQL server owns jobs, the outbox, and print grants. Private Blob and Queue endpoints, the Vault endpoint, and their DNS links are in the workload VNet. The central ACR requires authentication and is reachable from the GitHub-hosted build runner. It is in a separate custody group and retains the same signed digests across stages.

## Authorization and local checks

Use an explicitly approved tenant, subscription, region, resource group, budget, and billing owner. No workflow creates a subscription, registers an Entra application, or creates a resource group. Do not use the commands below against a tenant or environment chosen by discovery. Sandbox groups must use a fresh `vellum-sandbox-*` name with only disposable synthetic data. Tag groups `project=vellum`, `stage`, `owner`, `instanceId` (fresh UUID), and `expiresOn` (UTC `YYYY-MM-DDTHH:MM:SSZ`). For an isolated restore, add `recoveryOnly=true`. Persistent groups use their next approved review date. Budget alerts and a group expiry are operational controls, not spending caps or automatic deletion.

```bash
bash infra/tools.sh /tmp/vellum-bin bicep
bash infra/tools.sh /tmp/vellum-bin actionlint
PATH="/tmp/vellum-bin:$PATH" bash infra/validate.sh service/migrations/0001_jobs.sql
```

Omit the migration path on a checkout before the service lands. Checks run the real Bicep compiler/linter, check compiled ARM contracts, lint Actions, and run the SQL fence against disposable TLS PostgreSQL. They do not contact Azure. For the local image, use a clean disposable checkout with Buildx and Node/npm on the build host:

```bash
bash infra/pack-azure-studio.sh
docker buildx build --platform linux/amd64 --load -f service/Dockerfile -t vellum-service:local .
```

The first step exports the container-built Studio, runs the common packer offline after seeding the locked npm cache, and stages only `enterprise-auth/` and `THIRD-PARTY-NOTICES/msal.json` under `.azure-studio/`. With a preseeded npm cache set `npm_config_offline=true` to skip seeding. This does not provision the Rust build inputs. Use the same checkout and builder for both steps. Discard the generated directory with the build context. The image verifies the complete identity asset set; refresh its sorted SHA-256 inventory digest in `service/Dockerfile` when changing those assets. Node/npm are not runtime dependencies.

The web build generates `THIRD-PARTY-NOTICES/` before the identity overlay. It uses the pinned Cargo About tool and release policy, checks coverage against Web's locked normal WASM dependencies (excluding host proc macros), and includes upstream notices, Rust library terms and the Trunk bootstrap license. The packaged stage checks the generated files after adding MSAL. Keep the entire directory with Studio.

To check the notice payload without starting the service, run `python3 infra/test-studio-notices.py PATH/TO/THIRD-PARTY-NOTICES` from the repository root against the `studio-export` output or the image's `/app/studio/THIRD-PARTY-NOTICES`. Use Python 3.11+, the builder's Rust toolchain, pinned `cargo-about` on PATH and Cargo's locked crates.io cache. The check compares upstream files with checksum-verified archives and exercises missing dependency rejection.

Then run `bash infra/smoke-image.sh vellum-service:local`; it runs the packaged migration and verifies the packaged API serves its actual WASM from the same origin in loopback mode. The Dockerfile builds the independent locked Rust service and the repository's actual locked Trunk/WASM studio at the same source. It does not build the native studio.

## Optional Studio sign-in

Leave `VELLUM_ENTRA_SPA_CLIENT_ID` unset in `azure-<stage>-deploy` to omit browser configuration. To enable it, set that variable to the approved public SPA application's non-nil lowercase UUID, distinct from the API audience and workload identity. Register the exact SPA redirect `https://<human-api-host>/enterprise-auth/redirect.html` for the intended HTTPS origin and approve only the required delegated API scopes. Do not supply a client secret. Keep the same setting through validation, rollout and restored ingress. Changing it requires an application deployment, not a new image.

Serve Studio at the human API origin with `/enterprise-auth/` and `/v1/browser-identity` at its root. A nested static mount alone does not provide sign-in. Check the configuration response is non-cacheable and contains only the approved tenant, audience and client ID; without the setting expect 404. Check the redirect, JavaScript modules and MIT notices at that same origin. Agent, worker and job configurations do not receive the SPA client ID.

## Bootstrap the approved foundation

1. Pre-create the authorized tagged registry and workload groups and approve their cost limits. Use the Azure CLI already authenticated to the *named* subscription. Read the named group's tags and existing budget before changes:

   ```bash
   az group show --subscription "$AZURE_SUBSCRIPTION_ID" -n "$GROUP" --query '{region:location,tags:tags}'
   az consumption budget list --subscription "$AZURE_SUBSCRIPTION_ID" -g "$GROUP"
   ```

2. From the private admin path, set the non-secret environment `GROUP`, `VELLUM_NAME` (3–12 lowercase letters/digits, starts with a letter), `REGION`, `INSTANCE`, `STAGE`, `AZURE_SUBSCRIPTION_ID`, and `AZURE_TENANT_ID`. Set `STAGE=registry` for the shared group. Use an external ARM parameters JSON file (top-level `parameters`, values under `{ "value": ... }`). Use `bash infra/foundation.sh validate <parameters>` and `what-if` first, and run `create` in the approved provisioning window. The script pins group/account custody and uses incremental deployments named `vellum-registry` or `vellum-foundation`.
3. Create `registry.bicep` first. Copy its three outputs into the workload foundation's `registryName`, `registryResourceGroup` (the shared group), and `registrySubscription` (the registry deployment's `registrySubscription` output). Supply `monthlyBudget`, `budgetStart` (first of an eligible month), `budgetEnd`, and `budgetEmails`. The privileged foundation operator needs exact network, budget, workload and data-role assignment authority, including the scoped ACR pull assignment in the central group. In a password sandbox use private `postgresAdmin` and `postgresAdminPassword`; persistent stages use `postgresEntraAdminObjectId` and `postgresEntraAdminName`, and PostgreSQL password authentication is disabled. Keep any password parameter in an access-restricted external file or an ARM Key Vault parameter reference. Never commit it or type it into a workflow.
4. In the approved VNet, set up separate database principals for `api`, `agent`, `worker`, `migrate`, and `fence`, using the service DB grants contract. For persistent stages map each runtime or fence UAMI **object ID** to its PostgreSQL principal using PostgreSQL's Entra administrator. Key Vault entries `db-api`, `db-agent`, `db-worker`, `db-migrate` each carry that role's URL with the unified form `postgresql://<role>@<foundation-postgres-fqdn>/vellum?sslmode=verify-full`; the managed identity variant contains no password. The image refuses a host or database override before starting the service. The password sandbox can also set `print-fence-password` for its independent fence SQL principal. Assign access with `infra/bindings.bicep` after creating the secrets (`sandboxFencePassword=true` only for that sandbox). Record the secret **version IDs** for workflows. Never use a password sandbox as proof of PostgreSQL managed identity.
5. Configure the already approved Entra API audience and tenant. Delegate `Revisions.Publish` and `Jobs.Operate` to human workflows, still checked against service SQL tenant/site assignments. Use application role `Jobs.Agent` with `idtyp=app` for unattended agents. Only the dedicated ACA agent ingress requests a client certificate. The service expects the ingress-injected `X-Forwarded-Client-Cert` `Hash` (SHA-256 over DER) and matches it to the enrolled agent and Entra app in SQL. Validate that an external caller cannot substitute that header and that unenrolled, expired and revoked certs fail; ACA's request for a certificate alone does not authorize a site.

API has Blob Data Contributor on `artifacts`, agent has Blob Data Reader there, worker has Queue Data Contributor on `jobs`; migrate and fence have no Blob/Queue roles. The pull UAMI has only AcrPull on the central ACR and is unavailable in the containers. The migration SQL principal owns schema changes; the fence principal can only inspect attempt/receipt IDs and change the singleton's epoch and enabled columns. Application principals cannot mutate it.

## Protected Actions environments

Create environments explicitly and allow only protected `main` deployments. Require reviewers (no self-approval) and keep environment variables under release custody. `federation.bicep` binds an existing deployment UAMI to the exact GitHub `repo:OWNER/REPO:environment:ENVIRONMENT` OIDC subject. Set `AZURE_CLIENT_ID`, `AZURE_TENANT_ID`, and `AZURE_SUBSCRIPTION_ID` as environment variables, not a federated credential JSON or shared service principal secret. Each environment also needs `VELLUM_RESOURCE_GROUP`, `VELLUM_NAME`, `VELLUM_REGION`, and `VELLUM_INSTANCE`; those must match the originally approved tags. Use separate principals with resource-scoped roles:

- `azure-image`: shared registry group (tag `stage=registry`); can read group/deployment outputs and push images and referrers to the central ACR. No workload permissions.
- `azure-<stage>-deploy`: read target and foundation, inspect/pull central ACR, validate and deploy only the migration job and the API/agent/worker apps; read those identities and assign them to their workload. It needs ARM deployment permissions and job execution read/start for migration and API traffic control. It has no Key Vault data-plane read, database grant access, or authority over the fence job. Set `VELLUM_ENTRA_AUDIENCE` and `VELLUM_DB_SECRET_VERSIONS` (JSON object whose four keys are `api`, `agent`, `worker`, `migrate`).
- `azure-<stage>-fence` and `azure-<stage>-print-release`: read target/foundation, inspect/pull central ACR, deploy and run only the fence job with its own UAMI and pull UAMI. Set `VELLUM_FENCE_PGUSER`, and only for a password sandbox set `VELLUM_FENCE_SECRET_VERSION`. For a restore, also record `VELLUM_RESTORE_SOURCE_EPOCH` in the fence environment and apply `print-fence-grants.sql` with `-v restore_checks=true`. These workflows cannot read database passwords. PostgreSQL and Key Vault are reached from a manual ACA job on the workload VNet; GitHub needs no runner with private data-plane network access. Restrict direct job starts and job-template changes to these protected identities and the designated incident operator.
- `azure-<stage>-recovery`: isolated restore group only. It can deploy and run the `recovery` job with its own UAMI and pull UAMI, and verify artifacts from central ACR. Bind the DB principal to `vellum_recovery`, grant it only Blob Data Reader on recovery `artifacts`, set `VELLUM_RECOVERY_SECRET_VERSION` for `db-recovery` (`bindings.bicep` with `recoveryEnabled=true`), and record the fenced source epoch as `VELLUM_RESTORE_SOURCE_EPOCH`. The job uses no Queue access. Treat operator arguments and Azure execution logs as operational evidence; use opaque references only.
- `azure-sandbox-teardown`: delete only the named sandbox group; the external ACR assignment deletion requires authority for that group's AcrPull assignment, not ownership of the registry. Record the approved full ACR ID in `VELLUM_ACR_RESOURCE_ID`, so a partial foundation failure can still clean the exact sandbox assignment. Set the resource group tags, explicit TTL, and ID before any cloud changes. Use `teardown-failed` promptly on failed qualification or `teardown-expired` at expiry; verify both group disappearance and residual soft-deleted Key Vault retention. Leave shared artifacts and budgets in their assigned custody.

Register required Azure resource providers through the approved subscription administrator. Review capabilities for the approved location, network address ranges (`10.24.0.0/22` in `modules/network.bicep`), region/SKU availability, ACA ACR ARM-audience tokens, private DNS, monitor routing, and RBAC propagation in the real target. Use an approved tag name rather than a generic cross-tenant search. If environment protection or scoped roles are unavailable, stop before deploying.

## Production pilot and expansion

`release-print` checks two protected records before dispatching the fence job.
In `VELLUM_PRINT_APPROVAL` name the current `cohort` and its exact `sites`
array (`id`, `hardware`, `printerGroup`). The fence is instance-wide: reviewers
must verify actual enrollment and isolation separately before approving it.

In `VELLUM_STAGE_APPROVAL`, bind `instance`, `region`, `image`, `operations`,
`source`, `epoch`, `qualifiedIn: staging`, UTC `expiresOn`, HTTPS `evidence`
and `canaryObserved: true`. Require successful `checks` for `identityTls`,
`backup`, `rollback`, `workerDrain`, `agentCompatibility`, `restore`, `telemetry`
and `budget`. Repeat the same instance, region and artifact pins in `pilot`,
each ordered `cohorts` entry and its `acceptance`. The approved `pilot` has
`cohortCount: 1`, HTTPS evidence and one `site`. Start with exactly that site.
Each approved cohort has a unique `id`, new `sites`, and a `supportOwner`.
Its `acceptance` records `accepted`, `rollback`, HTTPS evidence, `cohort`,
`sites` and `measuredIn`: staging for the first site's scope, then production
measurements of the immediately preceding cohort before each expansion.

Set protected `targets` for `rpoSeconds`, `rtoSeconds`, `budget` (maximum),
`load`, `retentionDays` (minimum), `service`, `support` and any additional
approved metrics. Each has `unit`, `direction` (`min` or `max`) and numeric
`target`. Supply matching `measurements` with `unit` and numeric `observed`
in each acceptance. No defaults apply. See `test-cohort-gate.sh` for the
synthetic record shape; these examples do not qualify a site or set policy.

## Private compatibility execution

Provision `role-check.bicep` separately for `api`, `agent` and `worker` on
the approved private environment, using workload tags, host, signed image,
registry and each existing role's pinned DB secret version. This template
creates no principal or grant. The original deployment permissions alone
are insufficient: the protected deploy identity needs read/start and
execution read on those three jobs plus workspace metadata and scoped
`ContainerAppConsoleLogs` query access. Keep job configuration and secret
rotation under exclusive custody. The runtime roles need the service's
three-column history read grant. Never substitute the migration job.

Use `api-canary`, `api-promote` or `api-rollback` with the currently deployed agent epoch, the target's
protected `VELLUM_DB_SECRET_VERSIONS` and a named signed API revision.
For a split or live upgrade, pin `VELLUM_STABLE_SOURCE_COMMIT` for the
existing API digest and, for live rollout, `VELLUM_INCUMBENT_SOURCES`
with separate `agent` and `worker` source commits. Each observed digest
must verify against its own source, including when API rollback has
left the other roles on a different release. The common stage concurrency group
must cover migration, checks and the switch; prohibit out-of-band changes.
`role-admission.py` overrides only a manual single-replica execution,
with the verified image, `check-compatibility` argument and ordinary role
configuration. It requires a fresh matching execution template, successful
completion and one matching v1 stdout record from that execution. All roles
share a 12-minute ingestion deadline per admission phase. Only absent rows
permit another query for those same executions; invalid, duplicate or
conflicting evidence fails immediately. A phase is bounded to 32 minutes
(24 for traffic). A new attempt must not submit a cached verdict.
Confirm execution names, image and stream in dedicated diagnostics
on the managed target before relying on this path.

An overlapping rollout is limited to an already identical schema.
All incumbent and proposed roles must pass before the
mandatory migration and again after it. For a history change, isolate
and drain the old deployment separately and use an app-free target.
Only that path migrates before checking the new application. Planned
roles bind to the fenced run/attempt and digest before ACA creates their
revision names. Restored ingress and API traffic recheck named revisions.
Failure never promotes traffic, opens printing or downgrades the database.

## Signed rollout and rollback

**Exception: first serial-production upgrade.** The overlapping rollout, stable
API canary and traffic rollback below do not apply to 0001 + 0003 → 0001 +
0002 + 0003. Follow the maintenance boundary in `service/README.md`. Disable
prior revisions, triggers, queued deployments and automatic restart/rollback;
a zero traffic weight is insufficient. If old and new revisions share access,
require independently verified isolation before granting the new generation
access. Stop if the deployment path cannot enforce this separation.

1. Dispatch **Azure service image** from protected `main` after service and studio code are present. Record both `vellum-service` and `vellum-operations` digest references and the source commit. The workflow records SLSA GitHub provenance and a separate keyless Cosign signature for each exact registry digest. Deploy verifies both against the workflow path, protected `main`, source SHA and GitHub OIDC issuer. No placeholder revision or mutable tag is used by ACA. The `what-if` deploy operation runs ARM validation and what-if with the verified service digest without mutating the target.
2. For an empty database, dispatch `bootstrap-schema`. It runs only the exact `migrate` execution. An administrator on the private admin path applies `service/deploy/postgresql-grants.sql` and `infra/print-fence-grants.sql`, binds the principals to their roles and verifies effective grants. Check that the new database starts with the nil epoch and grants disabled. Run `rollout` with expected nil epoch, a fresh non-nil UUID and both signed digests. For an upgrade, pin current API traffic to a named stable revision first and supply its name; separate DB secret rotation from the app canary. New schemas must remain compatible with the current stable API and the draining workers.
3. `rollout` closes grants using the same advisory lock as the service, waits for SQL to confirm no unreceipted attempts by failing closed when there are any, then sets the next epoch while still closed. Reconcile remaining attempts with agent journals and evidence before retrying. Never turn a possible physical handoff into a synthetic successful receipt or resubmit work of unknown disposition. Migrate using the signed image, then install API, agent and worker revisions. The old agent epoch cannot grant; do not release during replica overlap. Workers may finish authorized outbox transactions while draining; an HTTP traffic split is not a worker or agent rollout. The shared GitHub concurrency group serializes operations for a stage. Other direct administrators must use the same custody window.
4. Inspect the candidate's named revision URL, positive and negative identity checks, replay, queue and receipt tests before routing traffic. Use `api-canary` for a small explicit split and `api-promote` later for 100% to the named revision. Release custodians keep `VELLUM_API_STABLE_REVISIONS` in the protected deploy environment: a JSON object with `instance`, `region`, `stage`, and a `revisions` object mapping each previously promoted revision name to its exact service digest. Seed it from the independently approved deployed baseline; add a candidate only after promotion is confirmed. Neither health, signing, nor a rollout makes a revision eligible. The canary remainder goes to a recorded healthy revision with its matching image; `api-rollback` also requires that record and re-verifies the digest/source. Rollback does not need a new canary approval; print remains independently fenced and queued work does not change versions. If the worker or agent also needs rollback, close grants and roll out the compatible prior digest with a **new** epoch. Do not roll PostgreSQL back in place or reuse an epoch.
5. Only after the workload is healthy and evidence reviewed, set `VELLUM_PRINT_APPROVAL` in the release environment. Its JSON contains `instance`, `epoch`, `source`, `image` (service digest), `operations` (operations digest), `journalsReconciled: true`, `evidence` (private approved record URL), and `recovery` (boolean); recovery additionally requires `restoredBlobsVerified: true`. Use `release-print` as a distinct approved action. It re-verifies the artifacts and running roles/agent epoch, requires 100% named API promotion, and opens only the matching closed epoch if no unreceipted attempts remain. In a disposable sandbox release only to the capture gateway. An incident close uses the current epoch and never changes HTTP traffic. If GitHub is unavailable, use `infra/print-fence.sh close` with the separate authorized SQL principal from the private admin path.

## Isolated restore

1. Close and fence the source; capture its restore point in UTC and deployment/catalog/Blob retention evidence. Isolate source dispatch and agents from the recovery target. Use a different approved group, instance, VNet, Blob account, and empty Queue. Deploy the foundation with `postgresMode=network-only`, leaving it app-free. Restore in that network using its `postgresSubnet` and `postgresDnsZone` outputs:

   ```bash
   az postgres flexible-server restore --resource-group "$GROUP" --name "$RECOVERED_SERVER" \
     --source-server "$SOURCE_SERVER_RESOURCE_ID" --restore-time "$RESTORE_TIME_UTC" \
     --subnet "$RESTORE_SUBNET_ID" --private-dns-zone "$RESTORE_DNS_ZONE_ID"
   ```

2. Reapply foundation in `recovered` mode with `recoveredPostgresName`; it checks the restored server is private and uses the approved subnet. Use its new server FQDN, database principals and versioned Key Vault URLs. While disconnected verify PostgreSQL TLS/configuration, then run `begin-restore` from the fence environment with the current restored snapshot epoch and a fresh target-only epoch. This atomically closes grants, rotates the epoch and blocks new submissions for recovery; do not use ordinary rotation here. No apps, site DNS cutover, or worker connection during this phase. Compute the complete Blob reference set from the restored database and run `SOURCE_STORAGE=<authorized-backup-account> bash infra/restore-blobs.sh` from the authorized private data-plane path with source reader and destination writer roles. It verifies referenced bytes by SHA-256, checks the destination copy without overwrite, and emits a manifest hash and count without object or label content. Restore authorized prior Blob versions if current objects are missing; never substitute different bytes.
3. Dispatch **Azure isolated job recovery** with `prepare-restore` for the exact closed target epoch. It creates a durable default hold for every unattempted outstanding job, including jobs already ready in the snapshot. Use `hold-restored-job` for possible post-snapshot output and keep all missing journal coverage held.
   Before proposing a clear, copy the requested payload from the restored Blob target and record `instance`, `restoredHost`, `sourceEpoch`, `closedEpoch`, `job`, `payloadSha256`, and `payloadBytes` from the isolated target and its DB. Independently confirm that the source is fenced and that the retained journals cover every gateway that could have claimed the job, including after the snapshot. Record that review as `sourceFenced: true`, `completeJournalCoverage: true`, and a `gateways` array of `{id, endpoint, sha256}` entries. The digest pins the original retained `<id>.jsonl`; an empty journal alone cannot establish coverage. Keep the inventory and copies private.

   ```bash
   python3 infra/restore-preflight.py --agent /trusted/vellum \
     --evidence /private/inventory.json --journals /private/retained-journals \
     --payload /private/restored-payload
   ```

   Use single-link regular files in a private directory with no symlinks in the path. For a [prepared v2 gateway](../PRINTING.md#prepared-diagnostic-storage), retain the stopped journal and ledger together. Copy the ledger byte-for-byte to `<id>.ledger` beside `<id>.jsonl`. Add `ledgerId` (the original `prepared.id` UUID) and `ledgerSha256` (lowercase SHA-256 of the entire retained ledger) to that gateway's inventory entry. Pin both files independently before moving them. Do not edit the recorded path, repair tails or run a copied journal.

   Preflight uses the normal agent's read-only journal reader for both versions. It never opens the path recorded by the gateway. For connected v2 histories it also verifies the ledger header, contiguous attempt markers, capture lengths and payload digests through the exact end of the file. A queue marker is not proof of physical output. A witnessed start for the requested job, unresolved claim or receipt, torn/missing/mismatched evidence or wrong payload leaves the hold in place. Keep uncertain, failed and offline prepared histories held for separate reconciliation. Even a complete append without its outcome is not a receipt or permission to resend.

   Preflight success proposes a nonsecret JSON record. After independent review, the recovery environment custodian adds `approved: true` and installs that one record as `VELLUM_RECOVERY_JOB_APPROVAL`. Dispatch `recover-job` with its `journalRef`, job UUID, closed epoch, verified payload digest, and operator UUID. The runner binds the record to the target and job before dispatch. The service still verifies the closed epoch, job eligibility, restored revision and payload before clearing that hold. It repairs readiness when eligible without republishing a message or creating a synthetic attempt/receipt. Preflight does not set print approval; failed/poison or unknown output stays held.
4. Record verified references, source fencing, queue isolation, journal and readiness disposition, measured RPO/RTO and the private evidence record. Set `VELLUM_RECOVERY_APPROVAL` on the protected deploy environment (`instance`, `restoredHost`, `referencesSha256`, `sourceEpoch`, `closedEpoch`, `journalsReconciled` or `unavailableJournalsHeld`, `readinessReconciled`, `sourceFenceClosed`, `previousQueuesIsolated`). For initial recovered rollout use the prepared target-only epoch in **both** epoch inputs; do not rotate it. API and agent ingress stay private for verification. Separately approve `release-print` (use the same epoch and declare the journal disposition). The SQL fence checks the exact preparation receipt and authority for every restored job, then atomically ends restore mode and reopens new claims; per-job holds persist. Only the successful restore release can hand the target instance/epoch to the protected deployment job that reattaches external ingress and records the activation on the API. Subsequent upgrades and incident reopens use normal controls only with the recorded activation for that foundation host and instance, backed by its exact SQL receipt. The restored server and holds stay in place. If a `begin-restore` result was lost, retry the original request; only the exact target epoch already closed and in restore mode is considered successful.

## Evidence and operations

Container Apps use Azure Monitor console/system logs in the workload region with the approved workspace `telemetryRetentionDays`. For an existing environment, run `bash infra/configure-monitor.sh suspend` in the approved maintenance window before updating the foundation or redaction. It removes only Vellum's legacy `vellum-logs` and current `vellum-redacted-logs` settings from the exact environment and confirms collection is suspended. Incremental foundation updates cannot remove the legacy setting by omission. Route previously retained unredacted records through the workspace owner's approved retention and access procedure; a new transformation does not rewrite them. Fresh foundations have no diagnostic setting.

`configure-monitor.sh validate|what-if|apply redaction|alerts <private-policy.json>` verifies the tagged foundation ID, region, retention and thresholds. The policy contains `instance`, `region`, `stage`, `retentionDays`, `actionGroupId`, `maxQueueDepth`, `maxQueueAgeSeconds`, `maxJobAgeSeconds`, `maxReadinessLatencySeconds`, `contactDeadlineMinutes` (5–30), and `expectedAgents` (unique opaque enrolled agent UUIDs). Attach `redaction` to the workspace with collection suspended. Qualify `alerts` in a synthetic-only group before enabling `vellum-redacted-logs` in a persistent environment, where `redactionVerified` and a `redactionEvidence` link are required. Check both supported table settings, actual retention/delivery and redaction of sentinels before admitting customer data.

The workspace DCR discards raw console messages, unrecognized events, and raw platform message text.
For role-check job stdout only, it reconstructs the exact v1 `vellum` database proof
and retains execution and pinned image metadata for admission. Every other stdout
line from those executions becomes an invalid marker, so extra output cannot
silently turn into a single successful receipt. Qualify the actual execution
name, stream, image and transformed rows before relying on this channel.
The alerts use:

- `queue_sample`: count of unattempted active pending/ready jobs, excluding failed output; oldest unfinished job age includes held output, and oldest unsent nonfailed outbox age is nullable. This is PostgreSQL's durable backlog, not Azure Storage's approximate count. `queue_sample_failed` never acts as zero; a missing valid sample alerts separately. The emitter reads an aggregate-only database view.
- `ready_latency`: seconds between creation and first durable readiness. Replays do not emit another measurement.
- `agent_heartbeat`: an opaque enrolled UUID from authenticated claims and receipts, including empty/fenced polls. Missing contact is measured against an approved roster, not inferred from absence of jobs. Agents can wait for receipts, fail journal checks, lose WAN, or exit one-shot mode; this signal is not process liveness or proof of physical output. Choose the contact budget using observed request and ingestion delay; the default is five minutes.
- Redacted dependency/queue failures, uncertain receipts, and the isolated restore job's result. The Sev1 restore query includes the platform's deadline and retry-limit terminal reasons, even if the wrapper never reports an outcome. Qualify both paths with synthetic failures; a completed reconciliation command is not a complete restore or RPO/RTO measurement.

For later stages, set `VELLUM_STAGE_APPROVAL` in the protected deploy, fence and print-release environments. This record binds `instance`, `region`, `qualifiedIn` (sandbox for staging; staging for production), `image`, `operations`, `source`, `expiresOn`, and an approved `evidence` URL. `checks` requires the preceding stage's `identityTls`, `rollback`, `workerDrain`, `agentCompatibility`, `restore`, `telemetry` and `budget` evidence. During the canary provide `maxCanaryPercent` (1–50) and set `canaryObserved` only after the measured canary passes. Production grant release additionally requires `pilot` with `cohortCount: 1`, `approved: true`, and an evidence URL for the approved site and enrolled hardware scope. The release review checks actual cohort isolation; approval JSON alone does not enroll a site or establish RBAC, physical or Azure results.

Cloud acceptance remains open until independently demonstrated: real OIDC and scoped RBAC allow/deny (including PostgreSQL token refresh and wrong role), private routing/TLS and cert rotation/revocation, same-origin studio, capture gateway, duplicate logical submission, worker restart/drain, rollback and measured restore. Keep Windows/Linux service, printer/driver/media and physical receipt/scan qualification separate from local or Azure emulator results.
