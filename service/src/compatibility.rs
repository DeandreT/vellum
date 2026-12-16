use std::fmt::Write;

use anyhow::{Result, ensure};
use ir::Sha256Digest;
use serde::Serialize;
use sqlx::{PgPool, postgres::PgConnectOptions};
use vellum_service::MIGRATIONS;

#[derive(Serialize)]
pub(super) struct Evidence {
    schema: &'static str,
    database: String,
    history_sha256: Sha256Digest,
}

pub(super) fn verify_target(url: &str, expected: &str) -> Result<()> {
    let options = url
        .parse::<PgConnectOptions>()
        .map_err(|_| anyhow::anyhow!("invalid database configuration"))?;
    ensure!(
        !expected.is_empty()
            && options.get_host() == expected
            && options.get_port() == 5432
            && options.get_socket().is_none()
            && options.get_database() == Some("vellum"),
        "unexpected database target"
    );
    Ok(())
}

type Entry = (i64, bool, Vec<u8>);

pub(super) async fn verify(db: &PgPool, local: bool) -> Result<Evidence> {
    let mut connection = db.acquire().await?;
    let database: String = sqlx::query_scalar("SELECT current_database()::text")
        .fetch_one(&mut *connection)
        .await?;
    ensure!(local || database == "vellum", "unexpected live database");
    let rows: Vec<Entry> = sqlx::query_as(
        "SELECT version, success, checksum FROM public._sqlx_migrations ORDER BY version",
    )
    .fetch_all(&mut *connection)
    .await?;
    Ok(Evidence {
        schema: "vellum.db-compat.v1",
        database,
        history_sha256: history(&rows)?,
    })
}

fn history(rows: &[Entry]) -> Result<Sha256Digest> {
    let expected = MIGRATIONS
        .iter()
        .filter(|m| m.migration_type.is_up_migration());
    match_history(rows, expected)
}

fn match_history<'a>(
    rows: &[Entry],
    mut expected: impl Iterator<Item = &'a sqlx::migrate::Migration>,
) -> Result<Sha256Digest> {
    let mut canonical = String::new();
    for (version, success, checksum) in rows {
        let Some(migration) = expected.next() else {
            anyhow::bail!("unknown applied migration");
        };
        ensure!(
            *success
                && *version == migration.version
                && checksum.as_slice() == migration.checksum.as_ref(),
            "incompatible migration history"
        );
        write!(canonical, "{version}:")?;
        for byte in checksum {
            write!(canonical, "{byte:02x}")?;
        }
        canonical.push('\n');
    }
    ensure!(expected.next().is_none(), "missing migration");
    Ok(Sha256Digest::of(canonical.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exact_successful_history_matches() {
        let rows: Vec<Entry> = MIGRATIONS
            .iter()
            .filter(|m| m.migration_type.is_up_migration())
            .map(|m| (m.version, true, m.checksum.to_vec()))
            .collect();
        // The analysis permission is additive, but the two generations still
        // cannot share a database. Pin the pre-0011 checksums independently.
        assert_eq!(
            match_history(&rows[..10], MIGRATIONS.iter().take(10))
                .unwrap()
                .as_str(),
            "963259bf8b27292da07a2bd17129e4eaad4d73e2861d4a89e1f017ec0be91b66"
        );
        assert_eq!(rows[10].0, 11);
        assert!(history(&rows[..10]).is_err());
        assert!(match_history(&rows[..11], MIGRATIONS.iter().take(10)).is_err());
        assert_eq!(
            match_history(&rows[..9], MIGRATIONS.iter().take(9))
                .unwrap()
                .as_str(),
            "8b1e7622fcd04592adba6095282d358afbefb378aef49b35f1a0dab731b0384a"
        );
        history(&rows).unwrap();
        // Independent SHA-384 of the original three immutable SQL files.
        assert_eq!(
            match_history(&rows[..3], MIGRATIONS.iter().take(3))
                .unwrap()
                .as_str(),
            "2f0734698da16f7228f56244ed8e296bd94b672c1635fec190e2a03349943229"
        );
        assert!(history(&rows[1..]).is_err());
        assert!(history(&rows[..rows.len() - 1]).is_err());
        let mut changed = rows.clone();
        changed[0].1 = false;
        assert!(history(&changed).is_err());
        changed.clone_from(&rows);
        changed[0].2[0] ^= 1;
        assert!(history(&changed).is_err());
        changed.clone_from(&rows);
        changed.push((9999, true, vec![0; 48]));
        assert!(history(&changed).is_err());
    }
}
