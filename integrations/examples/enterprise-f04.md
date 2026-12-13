# ERP item and MES work-order intake

Run from the repository root with matched `vellum` and `vellum-integrations` on PATH.
Use a new private directory for outputs. The synthetic routes are placeholders;
before submission configure approved tenant, site, revision and printer values
in each feed's mapping and set `VELLUM_URL` and `VELLUM_TOKEN`.

The two JSON workflows are ready for direct source-record proof. Alternatively,
use the same mappings with a frozen copy of the F04 SQLite snapshot:

```sh
sqlite3 "$out/source.db" < integrations/fixtures/erp-wms-mes.sql
python3 integrations/examples/lookup_workflow.py "$out/source.db" erp-item 000042 009999 > "$out/erp.json"
python3 integrations/examples/lookup_workflow.py "$out/source.db" mes-order WO-0107 WO-0109 > "$out/mes.json"
```

Package the [item](../../examples/erp-item.vellum) or
[work order](../../examples/mes-order.vellum) for review. Mapped submission
requires 4 × 6 inch stock (101.6 × 152.4 mm), even if a smaller package publishes:

```sh
feed=erp-item  # or mes-order
vellum package "examples/$feed.vellum" -o "$out/$feed.vpack"
```

Have the exact package approved and published for a tenant accepting mapped
records. Use its returned revision UUID, not the package hash or the fixture
placeholder. Controlled order lookups require a separate server-bound flow.
Set `revision_id` to that UUID, `name` to a fresh run name, and `input` to
`integrations/fixtures/$feed.json` or the corresponding lookup output above.
Use the same approved route for both representations. Stop on producer errors.

```sh
python3 - "$input" "$revision_id" "$out/$name.routed.json" <<'PY'
import json, sys, uuid
from pathlib import Path
plan = json.loads(Path(sys.argv[1]).read_bytes())
route, = plan["routes"]
route["mapping"]["revision_id"] = str(uuid.UUID(sys.argv[2]))
with open(sys.argv[3], "x", encoding="utf-8") as output:
    json.dump(plan, output)
PY
vellum-integrations prepare-workflow --snapshot "$out/$name.approved.json" "$out/$name.routed.json"
# Review the ordered proof before submitting the valid rows.
vellum-integrations submit-workflow --retained --reports "$out/$name.jsonl" "$out/$name.approved.json"
```

Exit 2 alone does not prove success. Check both JSONL rows for each feed:
row 1 must be `submitted` (125 g Café item `000042` or `WO-0107` dated
2026-02-03), with `replayed: false` on fresh admission and `replayed: true`
with the same job ID on exact replay. A `rejected` row, including HTTP 422,
is a failure. Row 2 must be `invalid_record` for missing item `009999` or
the impossible date on `WO-0109`. Reconcile every input ordinal with
the synced JSONL before acknowledging the source. Keep missing or unconfirmed
outcomes pending; respect retry delays and never retry a terminal conflict.
Recover against the retained approved bytes with a fresh report path, not a
new query. Keep previous reports. Stop on exit 1 and reconcile any partial file.

Each fixture models a single immutable issuance per item or order in a separate
source namespace. For repeated releases use an immutable upstream event ID in
both representations, not a mutable master ID or a new key per attempt.
