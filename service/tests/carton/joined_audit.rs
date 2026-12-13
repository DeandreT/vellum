use std::collections::BTreeSet;

use sqlx::PgPool;
use uuid::Uuid;

use super::{BATCH_COUNTER, SITE, TENANT};
use crate::{OTHER_SITE, OTHER_TENANT};

const OFFLINE_COUNTER: &str = "56000000-0000-4000-8000-000000000077";

pub(crate) struct BatchProof {
    pub(super) jobs: [Uuid; 20],
    pub(super) attempts: [Uuid; 20],
    pub(super) reprint: Uuid,
    pub(super) child_attempt: Uuid,
    pub(super) revision: Uuid,
    pub(super) instance: Uuid,
    pub(super) serial: String,
    pub(super) source: Option<Uuid>,
}

#[derive(sqlx::FromRow)]
struct Entry {
    job: Uuid,
    attempt: Uuid,
    request_key: Uuid,
    tenant: Uuid,
    site: Uuid,
    revision: Uuid,
    outcome: String,
    printer: String,
    sequence: Option<i64>,
    first_ordinal: Option<i64>,
    serial_count: Option<i32>,
    records: i64,
    serials: i64,
    instances: i64,
    cursor: Option<i64>,
    online: bool,
    offline: bool,
    job_actions: Vec<String>,
    attempt_actions: Vec<String>,
}

impl BatchProof {
    // Read after offline restart, lost acknowledgement and both syncs. The two
    // dedicated counters exclude baseline, rollover and uncertainty controls.
    pub(crate) async fn reconcile(self, db: &PgPool) {
        let source = self.source.expect("joined proof requires the intake CLI");
        let rows: Vec<Entry> = sqlx::query_as(
            "WITH originals AS (
                 SELECT job_id FROM production_jobs WHERE counter_id IN ($1,$2)
             ), scope AS (
                 SELECT job_id FROM originals UNION ALL
                 SELECT job_id FROM historical_reprints WHERE original_job_id IN (SELECT job_id FROM originals)
             )
             SELECT j.id AS job, a.id AS attempt, j.request_key, j.tenant_id AS tenant,
                    j.site_id AS site, j.revision_id AS revision, r.outcome, j.printer_id AS printer,
                    p.queue_sequence AS sequence, p.first_ordinal, p.serial_count, c.next_ordinal AS cursor,
                    (SELECT count(*) FROM production_records WHERE job_id=j.id) AS records,
                    (SELECT count(*) FROM production_serials s WHERE s.job_id=j.id
                     AND s.ordinal >= p.first_ordinal AND s.ordinal < p.first_ordinal+p.serial_count
                     AND s.serial=lpad((s.ordinal+1)::text,c.digits,'0')) AS serials,
                    (SELECT count(*) FROM production_instances WHERE job_id=j.id) AS instances,
                    (o.sent_at IS NOT NULL AND o.failed_at IS NULL AND j.ready_at IS NOT NULL
                     AND g.job_id IS NULL) AS online,
                    (g.journal_id IS NOT NULL AND g.started_unix_ms=g.expires_unix_ms-1000
                     AND g.finished_unix_ms IS NOT NULL AND o.job_id IS NULL AND j.ready_at IS NULL) AS offline,
                    ARRAY(SELECT action FROM audit WHERE object_id=j.id AND tenant_id=j.tenant_id
                          AND site_id=j.site_id AND subject=j.requested_by ORDER BY id) AS job_actions,
                    ARRAY(SELECT action FROM audit WHERE object_id=a.id AND tenant_id=a.tenant_id
                          AND site_id=a.site_id AND subject=a.agent_id ORDER BY id) AS attempt_actions
             FROM scope s JOIN jobs j ON j.id=s.job_id
             LEFT JOIN attempts a ON a.job_id=j.id LEFT JOIN receipts r ON r.attempt_id=a.id
             LEFT JOIN production_jobs p ON p.job_id=j.id
             LEFT JOIN serial_counters c ON (c.tenant_id,c.id)=(p.tenant_id,p.counter_id)
             LEFT JOIN outbox o ON o.job_id=j.id LEFT JOIN offline_print_grants g ON g.job_id=j.id",
        ).bind(BATCH_COUNTER.parse::<Uuid>().unwrap()).bind(OFFLINE_COUNTER.parse::<Uuid>().unwrap())
        .fetch_all(db).await.unwrap();
        assert_eq!(rows.len(), 23);
        let mut objects = BTreeSet::new();
        let mut keys = BTreeSet::new();
        let mut ranges = BTreeSet::new();
        let mut offline = BTreeSet::new();
        for row in rows {
            assert!(objects.insert(row.job) && objects.insert(row.attempt));
            assert!(keys.insert(row.request_key));
            println!(
                "F07 ledger job={} key={} attempt={} outcome={} printer={} sequence={:?} first_ordinal={:?}",
                row.job,
                row.request_key,
                row.attempt,
                row.outcome,
                row.printer,
                row.sequence,
                row.first_ordinal
            );
            let counts = (row.records, row.serials, row.instances);
            if row.offline {
                assert_eq!(
                    (row.tenant.to_string(), row.site.to_string()),
                    (OTHER_TENANT.into(), OTHER_SITE.into())
                );
                assert_eq!(counts, (1, 1, 1));
                assert_eq!((row.serial_count, row.cursor), (Some(1), Some(43)));
                assert!(offline.insert((row.first_ordinal.unwrap(), row.outcome)));
                assert_eq!(row.job_actions, ["offline_grant_prepared"]);
                assert_eq!(
                    row.attempt_actions,
                    ["offline_grant_checked_out", "offline_receipt_reconciled"]
                );
                continue;
            }
            assert!(row.online);
            assert_eq!(
                (row.tenant.to_string(), row.site.to_string()),
                (TENANT.into(), SITE.into())
            );
            assert_eq!(row.revision, self.revision);
            assert_eq!(row.outcome, "captured");
            assert_eq!(row.attempt_actions, ["attempt_granted", "receipt_recorded"]);
            if row.job == self.reprint {
                assert_eq!(row.attempt, self.child_attempt);
                assert_eq!(row.job_actions, ["historical_reprint_submitted"]);
                assert_eq!(counts, (0, 0, 0));
                assert!(row.first_ordinal.is_none());
            } else {
                let index = self.jobs.iter().position(|job| *job == row.job).unwrap();
                assert_eq!(row.attempt, self.attempts[index]);
                assert_eq!(row.request_key.get_version_num(), 5);
                assert_eq!(row.job_actions, ["job_submitted"]);
                assert_eq!(row.printer, if index < 10 { "batch-a" } else { "batch-b" });
                assert_eq!(row.sequence, Some((index % 10 + 1) as i64));
                assert_eq!(counts, (500, 750, 1500));
                assert_eq!((row.serial_count, row.cursor), (Some(750), Some(15000)));
                assert!(ranges.insert(row.first_ordinal.unwrap()));
            }
        }
        assert_eq!(ranges, (0..15000).step_by(750).collect());
        assert_eq!(
            offline,
            BTreeSet::from([(41, "captured".into()), (42, "uncertain".into())])
        );
        let audited: i64 = sqlx::query_scalar("SELECT count(*) FROM audit WHERE object_id=ANY($1)")
            .bind(objects.into_iter().collect::<Vec<_>>())
            .fetch_one(db)
            .await
            .unwrap();
        assert_eq!(audited, 69);
        let selected: Vec<(Uuid, Uuid, String, String, String)> = sqlx::query_as(
            "SELECT h.original_job_id,i.id,r.record_id,s.serial,h.reason
             FROM historical_reprints h JOIN historical_reprint_instances x ON x.job_id=h.job_id
             JOIN production_instances i ON i.id=x.original_instance_id
             JOIN production_serials s ON (s.job_id,s.ordinal)=(i.job_id,i.ordinal)
             JOIN production_records r ON (r.job_id,r.record_number)=(s.job_id,s.record_number)
             WHERE h.job_id=$1",
        )
        .bind(self.reprint)
        .fetch_all(db)
        .await
        .unwrap();
        assert_eq!(
            selected,
            [(
                self.jobs[6],
                self.instance,
                "J07-0250".into(),
                self.serial,
                "damaged-label".into()
            )]
        );
        println!(
            "F07_JOINED_AUDIT_OK source={source} originals=20 offline=2 reprint={} instance={} attempts=23 receipts=23 audits={audited}",
            self.reprint, self.instance
        );
    }
}
