mod compatibility;

use std::{env, net::SocketAddr, path::PathBuf, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use tracing_subscriber::util::SubscriberInitExt;
use uuid::Uuid;
use vellum_service::{
    MIGRATIONS,
    api::{App, Surface, browser_identity, router},
    auth::{Auth, Entra},
    database,
    recovery::{self, VerifiedPending},
    release::dispatch_schedule,
    storage::{Storage, init_http_tls},
    worker,
};

#[tokio::main]
async fn main() -> Result<()> {
    init_http_tls();
    let mut args = env::args().skip(1);
    let mode = args.next().context(
        "expected api, agent, worker, check-compatibility, migrate, prepare-restore, hold-restored-job or recover-job",
    )?;
    let check = mode == "check-compatibility";
    if check {
        ensure!(
            args.next().is_none(),
            "expected check-compatibility without arguments"
        );
        tracing_subscriber::fmt()
            .json()
            .with_writer(std::io::stderr)
            .finish()
            .try_init()?;
    } else {
        tracing_subscriber::fmt().json().finish().try_init()?;
    }
    let recovery = if mode == "recover-job" {
        let usage = "expected recover-job JOB_UUID CLOSED_EPOCH_UUID PAYLOAD_SHA256 OPERATOR_UUID EVIDENCE_REF";
        let options = VerifiedPending {
            job_id: args.next().context(usage)?.parse()?,
            closed_epoch: args.next().context(usage)?.parse()?,
            expected_payload: args.next().context(usage)?.try_into()?,
            operator: args.next().context(usage)?.parse()?,
            evidence_ref: args.next().context(usage)?,
        };
        ensure!(args.next().is_none(), "{usage}");
        Some(options)
    } else {
        None
    };
    let local = match env::var("VELLUM_MODE")?.as_str() {
        "local" => true,
        "azure" => false,
        _ => bail!("VELLUM_MODE must be local or azure"),
    };
    let db_identity = match env::var("VELLUM_DB_AUTH").as_deref() {
        Ok("password") | Err(env::VarError::NotPresent) => None,
        Ok("managed-identity") if !local => Some(env::var("AZURE_CLIENT_ID")?.parse()?),
        _ => bail!("expected VELLUM_DB_AUTH=password or Azure managed-identity"),
    };
    let url = env::var("DATABASE_URL")?;
    let runtime = check || matches!(mode.as_str(), "api" | "agent" | "worker");
    if runtime && !local {
        compatibility::verify_target(&url, &env::var("VELLUM_EXPECTED_DATABASE_HOST")?)?;
    }
    let db = database::connect(&url, !local, db_identity).await?;
    if runtime {
        let evidence = compatibility::verify(&db, local).await?;
        if check {
            println!("{}", serde_json::to_string(&evidence)?);
            return Ok(());
        }
    }
    if mode == "migrate" {
        MIGRATIONS.run(&db).await?;
        return Ok(());
    }
    if mode == "prepare-restore" || mode == "hold-restored-job" {
        let usage = "expected prepare-restore EPOCH OPERATOR EVIDENCE_REF or hold-restored-job JOB EPOCH OPERATOR JOURNAL_REF";
        let job: Option<Uuid> = if mode == "hold-restored-job" {
            Some(args.next().context(usage)?.parse()?)
        } else {
            None
        };
        let epoch = args.next().context(usage)?.parse()?;
        let operator = args.next().context(usage)?.parse()?;
        let reference = args.next().context(usage)?;
        ensure!(args.next().is_none(), "{usage}");
        if let Some(job) = job {
            recovery::record_handoff(&db, job, epoch, operator, &reference).await?;
        } else {
            recovery::prepare(&db, epoch, operator, &reference).await?;
        }
        return Ok(());
    }
    let identity = if local {
        None
    } else {
        Some(env::var("AZURE_CLIENT_ID")?.parse()?)
    };
    let storage = Storage::new(
        &env::var("VELLUM_BLOB_URL")?,
        &env::var("VELLUM_QUEUE_URL")?,
        identity,
    )?;
    if let Some(recovery) = recovery {
        recovery::make_ready(&db, &storage, recovery).await?;
        return Ok(());
    }
    match mode.as_str() {
        "worker" => tokio::select! {
            () = work(&db, &storage) => {},
            () = vellum_service::telemetry::sample_worker(&db) => {},
            () = shutdown() => {},
        },
        "api" | "agent" => {
            let address: SocketAddr = env::var("VELLUM_LISTEN")?.parse()?;
            ensure!(
                !local || address.ip().is_loopback(),
                "local auth requires a loopback listener"
            );
            let (auth, surface, identity) = if local {
                (
                    Auth::local(&env::var("VELLUM_LOCAL_IDENTITIES")?)?,
                    Surface::Local,
                    None,
                )
            } else {
                let tenant: Uuid = env::var("VELLUM_ENTRA_TENANT")?.parse()?;
                let audience: Uuid = env::var("VELLUM_ENTRA_AUDIENCE")?.parse()?;
                let surface = if mode == "agent" {
                    Surface::Agent
                } else {
                    Surface::Api
                };
                let identity = browser_identity::configured(surface, tenant, audience, || {
                    env::var("VELLUM_ENTRA_SPA_CLIENT_ID")
                })?;
                (
                    Auth::Entra(Entra::start(tenant, audience).await?),
                    surface,
                    identity,
                )
            };
            let studio = if matches!(surface, Surface::Agent) {
                None
            } else {
                env::var_os("VELLUM_STUDIO_DIST").map(PathBuf::from)
            };
            let listener = tokio::net::TcpListener::bind(address).await?;
            let claim_epoch = match surface {
                Surface::Agent | Surface::Local => env::var("VELLUM_CLAIM_EPOCH")
                    .ok()
                    .map(|value| value.parse())
                    .transpose()?,
                Surface::Api => None,
            };
            let has_studio = studio.is_some();
            let routes = router(
                App {
                    db,
                    storage,
                    auth,
                    claim_epoch,
                },
                surface,
                studio,
            );
            let routes = browser_identity::attach(routes, identity, has_studio);
            axum::serve(listener, routes)
                .with_graceful_shutdown(shutdown())
                .await?;
        }
        _ => bail!("unknown service process"),
    }
    Ok(())
}

async fn work(db: &sqlx::PgPool, storage: &Storage) {
    loop {
        for _ in 0..8 {
            match dispatch_schedule(db).await {
                Ok(true) => {}
                Ok(false) => break,
                Err(_) => {
                    tracing::warn!(event = "release_schedule_iteration_failed");
                    break;
                }
            }
        }
        for _ in 0..8 {
            match worker::dispatch(db, storage).await {
                Ok(true) => {}
                Ok(false) => break,
                Err(_) => {
                    tracing::error!(event = "outbox_iteration_failed");
                    break;
                }
            }
        }
        match worker::receive(storage, 60).await {
            Ok(messages) => {
                for message in messages {
                    if worker::consume(db, storage, message).await.is_err() {
                        tracing::warn!(event = "queue_consume_failed");
                    }
                }
            }
            Err(_) => tracing::warn!(event = "queue_receive_failed"),
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn shutdown() {
    #[cfg(unix)]
    if let Ok(mut terminate) =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! {
            _ = terminate.recv() => {},
            _ = tokio::signal::ctrl_c() => {},
        }
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}
