# Vellum 2.0 qualification matrix

Matrix revision 2 · 2026-12-11. This is the release target, not a support
announcement. The [1.0 compatibility guide](PILOT.md) describes the shipped
baseline. Use the [fixture definitions](qualification/FIXTURES.md) and the
[release audit](qualification/AUDIT.md) to qualify each target. The
[2.0 tracker](https://github.com/DeandreT/vellum/issues/10) indexes the
work for each stage.

**Missing** means no matching implementation or evidence is established here.
**Partial** means an implementation, narrower result, or enabling change exists
but does not meet the row. **Qualified** requires an exact profile and evidence
for every criterion in the row. `—` means no qualifying receipt. A baseline
receipt is for its stated version; it is never a pass for a later artifact.
Where a row lists multiple profiles or variants, report a separate result for
each. Only explicitly scoped profiles may be advertised.

Profiles: **W** = native Windows x64 MSVC on a named clean Windows client;
**L** = Linux x86-64, named distribution, display and GPU stack;
**B** = static web on named Chromium and Firefox versions, clean profile and
nested HTTP(S) deployment; **C** = connected browser workspace; **S** = Azure
service; **A** = Windows/Linux site agent; **H** = named physical device/media
profile. W/L/B local work must not require a cloud account. Owners below are
responsible functions, not individual staff assignments.

## Scope and 1.1 · Installed clients and artifact regression

| Case | Capability / owner | Profile and input | Pass criterion | Qualification and evidence |
| --- | --- | --- | --- | --- |
| `BASE-L` | Reference Linux CLI and studio / Distribution | L; signed 1.0.0, `F01`, public 0.9.0 rollback slot | Clean archive starts CLI and GPUI; reopen earlier carton/bin, exact 544-byte compile and receipt; switch back without changing retained labels. | Qualified for 1.0.0 on Arch x86-64/glibc 2.44, X11/Mesa software Vulkan only; [release][ga] and [baseline][audit]. |
| `BASE-B` | Reference static studio / Distribution | B; signed 1.0.0, `F01`, Chromium 158 and Firefox 161 on Arch | Nested WASM starts; deep-link carton and use searchable preview, edit bindings, export/reopen package. | Qualified for 1.0.0 only; public runtime is byte-identical to tested 1.0 preview, [baseline][audit]. |
| `11-WPKG` | Windows artifact and signing / Distribution | Windows x64 MSVC build; extracted exact candidate ZIP; `F01` | CLI and GPUI ship with examples/docs/notices; download and validate checksum, GitHub provenance and Cosign against the exact workflow/ref/commit; tamper and wrong identity fail. | Partial; [signed Windows Server rehearsal][win-evidence] passed on the landed tree. Public Windows ZIP acceptance is open. |
| `11-WCLI` | Installed Windows CLI and round-trip / Distribution | W; clean user ZIP install, `F01` | `--version` matches; earlier carton/bin open; compiled label and dry-run match the 1.0 oracle; bad data and output overwrite are denied. | Partial; the [signed Server 2025 ZIP][win-evidence] reproduced the exact carton. Client install and round-trip remain open. |
| `11-WUI` | Windows author desktop / Desktop | W; packaged GPUI; `F01` | Launch a real window; open/edit/export/reopen carton and earlier bin, retain physical layout, and capture readable screen evidence. | Missing for Windows client. The [Server 2025 native window][win-evidence] is a separate result. |
| `11-WUP` | Windows clean install, upgrade and rollback / Distribution | W; `F01`, two verified Windows versions | Install in a clean user location; switch versions with studios closed, preserve user files, and reopen upgraded/repacked inputs on rollback. Failed staging cannot activate. | Missing for Windows client. The [installer helper][installer-evidence] passed with one real signed rehearsal ZIP in PowerShell on Linux. |
| `11-LB` | Candidate Linux and web regression / Distribution | L and B; exact candidate archives; `F01` | Repeat `BASE-L` and `BASE-B` (or prove all web runtime bytes equal to an already-qualified same-profile build). Local default features work with no cloud account. | Partial; [1.0 baseline][audit] and signed-archive checks from the Windows rehearsal. Exact candidate consumer regression remains open. |

## 1.2 · Authoring, reuse and editable migration

| Case | Capability / owner | Profile and input | Pass criterion | Qualification and evidence |
| --- | --- | --- | --- | --- |
| `12-BLANK` | Design from blank / Studio | W, L, B author; `F02` | Set equivalent inch/mm stock, add static/bound text, Code 128, rectangle and line; preview two records, save and reopen editable files, independently decode both PNG values. | Partial; [landed #83](https://github.com/DeandreT/vellum/commit/af6f796362da1b9bd7e54d3fd966546a87e21fd5) qualifies the blank workflow on Linux Studio, Chromium and Firefox. `F02` reopens as `.vellum` and `.vpack`, and both Code 128 records decode at 203 dpi. `F01` remains byte-exact. [Windows](https://github.com/DeandreT/vellum/issues/22) and release-platform qualification remain open. |
| `12-GEOM` | Precision, editor tools and assets / Studio | W, L, B author; `F03` | Create/resize/rotate rich text, vector and raster assets, shapes and paths; verify guides/snap, grouping, layers, alignment, precision and undo/redo with saved geometry. | Partial; [editor tests][editor-tests] cover existing layers, selecting and moving. |
| `12-STOCK` | Layout and stock / Layouts | W, L, B; `F03` | Round-trip roll, continuous/black-mark, fanfold, preprinted and irregular formats; preserve margins/origin/orientation; explicit multi-up and partial-sheet position list has no duplicate or used cells. | Partial; 1.0 single-label stock/orientation; physical registration is `14-MEDIA`. |
| `12-REUSE` | International and reusable designs / Layouts | W, L, B; `F03` | Protected objects/styles are reusable; cycle translations, RTL/mixed scripts, fallback and overflow, conditional front/back/separator, and tables/repeating detail without shifting reference marks. | Missing —. |
| `12-DATA` | Typed author bindings / Data | W, L, B; `F02`, `F04` | Evaluate joins, lookup, formulas, masks, dates and check digits; typed identifiers keep zeros; preview-only override cannot change saved defaults or approved production data. | Partial; 1.0 typed values and preview boundary, [editor tests][editor-tests]. |
| `12-MIG` | Batch migration / Interchange | CLI and W/L/B editing; `F05` | Preserve originals; relocate/verify linked and embedded assets; remap fonts/fields/stocks; list losses per input. Editable design, placed artwork and print stream stay distinct. Multiple records decode correctly or block unsafe output. | Partial; [Linux CLI evidence][migration-evidence] covers mapped text/Code 39, refusal before output and explicit SVG artwork relocation. Studio runtime and remaining asset/font profiles are open. |
| `12-COUNTER` | Counter continuity on migration / Interchange | CLI and connected operator; `F05` | Live next value `0043` yields `0043`, then `0044`, or explicitly blocks for mapping. Baseline/start `0001` is not a substitute. | Partial; [Linux CLI][migration-evidence] refuses unknown live state before writing. Actual continuation remains unqualified. |

## 1.3 · Operator experience and first connected job

| Case | Capability / owner | Profile and input | Pass criterion | Qualification and evidence |
| --- | --- | --- | --- | --- |
| `13-FORM` | Restricted operator forms / Product | W/L restricted desktop/kiosk; C browser, mobile and supplier; `F04`, `F06` | Scan and lookup an order, preview approved version, restrict stock/printer/quantity/site, handle bad input with an actionable error, and never expose other operators’ data. | Missing —. |
| `13-SERIAL` | Serial allocation and historical reprint / Jobs | S + headless and operator clients; `F06`, `F07` | Copies share the allocated value; concurrent requests, retries, restarts, rollover/exhaustion cannot duplicate or lose allocations. Reasoned reprint retains original revision and serials without new allocation. | Missing —. |
| `13-JOB` | Publish → submit → capture / Jobs | C, S, Windows and Linux capture agents; `F01`, `F06` | Publish once, preview and submit twice with one key; one logical job, one allocation, one captured byte stream, one correlated audit. Same key with conflicting input fails. | Partial; [local service][local-service-evidence] pins the exact carton and records durable attempts and receipts. The combined browser/agent workflow and live serial allocation remain open. |
| `13-LOCAL` | Local Azure clients and DB / Service | Disposable Floci Azure 0.18.0 pinned by digest and real PostgreSQL; `F06`, `F09` | Every service PR: real SDK calls verify Blob digest/conditional updates/stale ETags; queue carries job IDs only and handles visibility, reorder, duplicate, stale pop receipt and poison work; DB migrations, tenant denial and serial uniqueness persist across worker restart. An idle outbox is woken and delivers. | Partial; [joined PostgreSQL and storage fixture][local-service-evidence] covers the local carton contract, SDK conflict checks and restore fencing. Broader faults and live Azure remain open. |
| `13-AZURE` | First signed Azure deployment / Service | Disposable, approved single-region Azure; `F06`, `F09` | Bicep and protected GitHub OIDC deploy the exact signed ACR digest; queue carries IDs only; one authorized job and one capture through an outbound site agent. Direct service-to-printer access is denied. Agent scope, negative identity/access tests, DNS/TLS, scaler/telemetry and tagged TTL teardown pass. | Missing — no Azure subscription, region or expenditure is assumed. |

## 1.4 · Print routes, physical output and specialist media

| Case | Capability / owner | Profile and input | Pass criterion | Qualification and evidence |
| --- | --- | --- | --- | --- |
| `14-ROUTES` | Installed queues and local transports / Print | A/W installed/shared queues, Windows USB, A/L CUPS/IPP(S) and supported USB, explicit TCP, C through trusted agent; `F08` | Distinguish RAW and driver-rendered modes; discover/query supported capabilities, route/restrict queues, report and control status, and record exact backend acceptance or a denied route. | Partial; [Linux joined CLI and agent][agent-evidence] passed exact local and loopback capture. Shared service, live queues and hardware remain separate. |
| `14-LANG` | Native/raster rendering and device assets / Print | H printer firmware and route; `F08` | Exercise ZPL, EPL, TSPL, CPCL and intended raster fallback by device capability. Prove resident fonts/graphics/templates deploy and recall with variable data; missing assets and unsupported operations are diagnosed. | Partial; [software thermal profiles][thermal-evidence] cover explicit native/raster modes, ZPL asset provisioning, and the declared TSPL2 BASIC/BMP, EPL2 form/PCX and CPCL text-format provisioning and recall bytes. Firmware support, retention, loaded asset readback and physical qualification remain open. |
| `14-SYMBOL` | Linear, 2D and industry profiles / Symbols | CLI/W/L/B + H; `F08` | Independently decode values/HRI: GS1 AIs, separators, checks, SSCC, GS1-128/DataMatrix/Digital Link; linear families, DataBar/composites, PDF417 and selected industry/postal profiles. Check quiet zones, dot rounding and configured ECC. | Partial; [format tests][format-tests] and `F01` establish only supported software subsets. |
| `14-MEDIA` | Sensors, registration and finishing / Hardware | H named profiles, thermal direct/transfer, sheet; `F08` | Count and measure 203/300/600-dpi labels, rolls and multi-up sheets; qualify sensors, offsets, cut/peel/rewind; scan on logistics, retail, lab/item and manufacturing/asset stock. Grade only with a calibrated verifier against declared thresholds. | Missing for hardware. [ZPL software captures][thermal-evidence] verify mode commands, dimensions and logical origins at 203/300/600 dpi. |
| `14-RFID` | Encode and verify EPC / Hardware | H matched printer/firmware/inlay/reader; `F08` | Printed identifier and EPC correlate per item; read back intended EPC independently; adjacent tag, bad tag and interrupted write are rejected or quarantined without reporting success. | Partial; [offline preparation and readback reconciliation](examples/print-qualification/README.md#f08-rfid-sscc96) exercise synthetic observations. Named encoder, firmware, reader and inlay evidence is still required. |
| `14-UNKNOWN` | Ambiguous physical handoff / Print operations | Windows USB and Linux network H, A; `F06`, `F08` | Inject failures before and after possible handoff. Retry the same claim/outcome without dispatching again; an unresolved start is uncertain and requires operator reconciliation before any reasoned reprint. | Partial; [Linux loopback faults][agent-evidence] preserved attempt and receipt without another send. Windows durability and physical reconciliation remain open. |

## 1.5 · Data, unattended automation and multi-site operation

| Case | Capability / owner | Profile and input | Pass criterion | Qualification and evidence |
| --- | --- | --- | --- | --- |
| `15-FILES` | Production data formats / Connectors | CLI, W/L/B and S as supported; `F04` | Import CSV/TSV, XLSX, JSON/XML with explicit schema/types; round-trip IDs, dates and Unicode. Reject malformed, duplicate or missing required values with record-level diagnostics. | Partial; Linux CLI `F04` verifies [CSV, TSV and flat XML][source-evidence], [values-only XLSX (#94)](https://github.com/DeandreT/vellum/commit/ca79bd8a5e34e8cc770453e2e23b1915de9a06d9) and [ordinary JSON arrays (#97)](https://github.com/DeandreT/vellum/commit/090d9c929700105461d72b9f14ce1c28e1cc1034). The five readers agree on typed records, ordered source keys and job IDs on replay. JSON Lines is a separate input path. Other client and service profiles remain open. |
| `15-DB` | Database and enterprise data / Connectors | S + W/L, SQL/ODBC and declared Windows OLE DB profiles; `F04` | Parameterized queries, fixed joins and key lookup produce expected ERP item, WMS carton and MES order records; deny disallowed queries, driver failover preserves item feedback. | Partial; [read-only SQLite fixture][source-evidence] exercises parameterized synthetic joins, rejection and replay. Live systems, ODBC/OLE DB and failover remain open. |
| `15-INPUT` | Unattended input paths / Automation | REST/SDK, CLI/headless, scheduled/file/SFTP, DB, HTTP/SOAP, queue/event and named industrial inputs; `F04`, `F07` | Replay each profile through its public entry point; map, loop, branch, route, callback and apply bounded error policy. No silent item loss or untracked retries. | Partial; [local HTTP CSV snapshot and replay][source-evidence] preserve a complete export before submitting jobs. Wider automation and live endpoints remain open. |
| `15-WMSCSV` | First unattended carton contract / Automation | Local WMS CSV, approved revision/site/printer and no device; `F04`, `F06` | Valid records create the expected logical jobs, leading zeros survive, invalid rows have individual errors, and same-key replay cannot schedule duplicate work. | Partial; [synthetic WMS CSV and the joined local service][local-service-evidence] preserved the two job IDs on replay and rejected two peer records separately. Browser and agent integration are separate. |
| `15-BATCH` | Durable load and ordering / Jobs | S with concurrent A, mixed consumers; `F07` | 20 concurrent jobs, 10,000 logical records, 15,000 distinct serials, 30,000 label instances; duplicate/reorder, outage and reprint reconcile in one audit. No throughput claim. | Missing —. |
| `15-OFFLINE` | Site routing and disconnected operators / Operations | Two A sites, restricted operator and scheduled client; `F06`, `F07` | Allow only prepared release/data/rights and scoped serial ranges until expiry; WAN loss, failover and return converge without cross-site disclosure, reused serials or unapproved offline printing. | Missing —. |

## 1.6 · Governance, security and recoverability

| Case | Capability / owner | Profile and input | Pass criterion | Qualification and evidence |
| --- | --- | --- | --- | --- |
| `16-LIFECYCLE` | Shared library and lifecycle / Governance | C/S roles and site boundaries; `F06`, `F09` | Version labels, assets and forms; diff, reject and independently approve; enforce required electronic signatures; timed publication/withdrawal/rollback, exact historical audit and reasoned selective reprint. | Partial; [policy library tests][policy-evidence] cover release decisions and retained package comparison. Hosted authorization, approval enforcement and electronic signatures remain unqualified. |
| `16-IDENTITY` | SSO, provisioning and authorization / Security | Entra users, provisioned roles, unattended identities, two orgs/sites, S/A; `F09` | Allow assigned operations; separately deny cross-tenant/site API, file/job/audit export, revoked identities and unauthorized approval. Site mTLS rotation/revocation, managed identities, scoped service access and Key Vault pass in Azure. | Missing — local fakes test interfaces, not Azure authorization. |
| `16-FLEET` | Fleet, deployment and live operations / Operations | Azure staging with current/older Windows and Linux agents; `F06`, `F09` | Validate private routes/DNS/TLS, signed identical artifact promotion, bounded slow jobs, canary/rollback, controlled worker drain and compatible agent upgrade. HTTP traffic switch alone cannot move queued work. | Missing —. |
| `16-RESTORE` | Restore, reconciliation and rollback / Operations | S staging with independently retained A journal; `F06`, `F09` | Worker/DB failure, isolated PostgreSQL and Blob restore, digest verification, journal reconciliation and reversible schema/worker rollback meet measured approved RPO/RTO with no accidental reprint. | Missing —. |
| `16-OPS` | Observability, retention and site rollout / Operations | S/A staging and approved physical site; `F08`, `F09` | Record job age/depth/latency/errors/unknown states, heartbeat and restore alerts without label contents/secrets; enforce approved residency, retention, SLO, load/cost/support, rollback and controlled expansion. | Missing — owner, budget, region and recovery targets need explicit requirements before production. |

## 1.9 candidate → 2.0 stable · Release gate

| Case | Capability / owner | Profile and input | Pass criterion | Qualification and evidence |
| --- | --- | --- | --- | --- |
| `20-STATE` | Clean 1.x migration and rollback / Distribution | Frozen W, L, B, C/S and A profiles; `F01`, `F05`–`F09` | Clean install and upgrade/rollback preserve labels, assets, next serials, unacknowledged receipts and audit. Recover through partially applied updates with no unexpected printing. | Partial; 1.0 local rollback only, [baseline][audit]. |
| `20-SUPPLY` | Exact artifact qualification / Release | Public packages and approved OCI digest for each deployment | Verify released bytes with GitHub Attestations and Cosign, including wrong identities and tamper. Retain visual, physical and cloud evidence against the released digests. | Partial; 1.0 Linux/web supply-chain baseline, [release][ga]. |
| `20-SCOPE` | Complete scoped matrix / Release | Frozen case revisions, profiles and receipts | Every required profile cell qualifies on the final artifacts; recertify changed behavior or evidence. No unknown, missing, blocked or silently omitted required row. Scope exclusions require explicit approval. | Missing — this matrix sets targets, not a 2.0 release result. |

[audit]: qualification/AUDIT.md#10-evidence-baseline
[carton-tests]: crates/cli/tests/carton.rs
[editor-tests]: crates/editor/tests/studio.rs
[format-tests]: crates/formats/tests/
[ga]: https://github.com/DeandreT/vellum/releases/tag/v1.0.0
[pilot]: PILOT.md
[win-evidence]: qualification/AUDIT.md#windows-server-artifact-rehearsal
[migration-evidence]: qualification/AUDIT.md#editable-migration-cli
[f08-evidence]: qualification/AUDIT.md#synthetic-print-station-fixtures
[wms-evidence]: qualification/AUDIT.md#synthetic-wms-client
[policy-evidence]: qualification/AUDIT.md#controlled-release-policy
[agent-evidence]: qualification/AUDIT.md#linux-managed-agent
[installer-evidence]: qualification/AUDIT.md#windows-installation-helper
[source-evidence]: qualification/AUDIT.md#synthetic-production-sources
[local-service-evidence]: qualification/AUDIT.md#local-carton-service
[thermal-evidence]: qualification/AUDIT.md#software-thermal-profiles
