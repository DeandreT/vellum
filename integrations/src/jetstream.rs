use std::{
    error::Error,
    fs::File,
    io::{self, Write},
    net::IpAddr,
    path::{Path, PathBuf},
    time::Duration,
};

use async_nats::{
    ConnectOptions,
    jetstream::{self, AckKind, consumer::AckPolicy, consumer::PullConsumer},
};
use futures_util::StreamExt;
use serde::Serialize;
use ureq::http::Uri;

use crate::{Client, ItemReport, Mapping, Outcome, submit_json_event};

type DeliveryError = Box<dyn Error + Send + Sync>;

/// An existing durable JetStream pull consumer owned by the source operator.
pub struct JetStreamInput<'a> {
    pub broker: &'a str,
    pub token: &'a str,
    pub stream: &'a str,
    pub consumer: &'a str,
    pub archive: &'a Path,
}

#[derive(Serialize)]
pub struct EventReport {
    pub stream: String,
    pub consumer: String,
    pub stream_sequence: u64,
    pub delivery_attempt: i64,
    #[serde(flatten)]
    pub item: ItemReport,
}

/// Process one available delivery. Publish a source snapshot before admission and
/// a durable report before settling the message. An idle pull returns `None`.
pub async fn submit_jetstream_one(
    client: Client,
    mapping: Mapping,
    input: JetStreamInput<'_>,
) -> Result<Option<EventReport>, DeliveryError> {
    let broker: Uri = input.broker.parse().map_err(|_| "invalid broker address")?;
    let authority = broker.authority().ok_or("missing broker host")?;
    let tls = broker.scheme_str() == Some("tls");
    let loopback = broker
        .host()
        .and_then(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().ok())
        .is_some_and(|ip| ip.is_loopback());
    if !(tls || broker.scheme_str() == Some("nats") && loopback)
        || authority.as_str().contains('@')
        || broker.path() != "/"
        || broker.query().is_some()
        || input.broker.contains('#')
    {
        return Err(
            "broker must use TLS, or NATS on a loopback IP, without embedded credentials".into(),
        );
    }
    if input.token.is_empty()
        || !input.token.bytes().all(|byte| byte.is_ascii_graphic())
        || ![input.stream, input.consumer].iter().all(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
        })
    {
        return Err("invalid JetStream stream, consumer or token configuration".into());
    }
    if !input.archive.is_dir() {
        return Err("JetStream needs an existing private archive directory".into());
    }
    let broker = ConnectOptions::with_token(input.token.to_owned())
        .require_tls(tls)
        .ignore_discovered_servers()
        .connection_timeout(Duration::from_secs(5))
        .request_timeout(Some(Duration::from_secs(5)))
        .connect(input.broker)
        .await
        .map_err(|_| "could not connect to JetStream broker")?;
    let jetstream = jetstream::new(broker);
    let stream = jetstream.get_stream(input.stream).await?;
    let consumer: PullConsumer = stream.get_consumer(input.consumer).await?;
    let config = &consumer.cached_info().config;
    if config.durable_name.as_deref() != Some(input.consumer)
        || config.ack_policy != AckPolicy::Explicit
        || config.ack_wait < Duration::from_secs(45)
        || config.max_deliver < 2
        || !config.backoff.is_empty()
    {
        return Err("JetStream requires a durable explicit-ack pull consumer with AckWait >= 45s, bounded MaxDeliver >= 2 and no custom BackOff".into());
    }
    let max_deliver = config.max_deliver;
    let mut messages = consumer.fetch().max_messages(1).messages().await?;
    let Some(message) = tokio::time::timeout(Duration::from_secs(10), messages.next())
        .await?
        .transpose()?
    else {
        return Ok(None);
    };
    let info = message.info()?;
    let envelope = Delivery {
        stream: info.stream.to_owned(),
        consumer: info.consumer.to_owned(),
        stream_sequence: info.stream_sequence,
        attempt: info.delivered,
    };
    let archive = input.archive.to_owned();
    let payload = message.payload.clone();
    let report = tokio::task::spawn_blocking(move || {
        process_event(&client, &mapping, archive, envelope, &payload)
    })
    .await??;

    match report.item.outcome {
        Outcome::Unconfirmed {
            retry_after_seconds,
            ..
        } if report.delivery_attempt < max_deliver => {
            let delay = Duration::from_secs(retry_after_seconds.unwrap_or(5).max(1));
            i64::try_from(delay.as_nanos())
                .map_err(|_| "Retry-After exceeds broker delay range")?;
            message.double_ack_with(AckKind::Nak(Some(delay))).await?;
        }
        Outcome::Unconfirmed { .. } => {
            // JetStream owns exhaustion; the unconfirmed outcome stays in the archive.
        }
        _ => message.double_ack().await?,
    }
    Ok(Some(report))
}

struct Delivery {
    stream: String,
    consumer: String,
    stream_sequence: u64,
    attempt: i64,
}

fn process_event(
    client: &Client,
    mapping: &Mapping,
    archive: PathBuf,
    envelope: Delivery,
    payload: &[u8],
) -> Result<EventReport, DeliveryError> {
    let directory = tempfile::Builder::new()
        .prefix("event-")
        .tempdir_in(&archive)?
        .keep();
    // Every delivery attempt has its own evidence. The stable business key
    // comes from the configured source ID and payload, not the broker sequence.
    write_evidence(&directory, "source.json", payload)?;
    #[cfg(unix)]
    File::open(&archive)?.sync_all()?;
    let mut item = None;
    submit_json_event(client, mapping, payload, |report| {
        item = Some(report);
        Ok(())
    })?;
    let report = EventReport {
        stream: envelope.stream,
        consumer: envelope.consumer,
        stream_sequence: envelope.stream_sequence,
        delivery_attempt: envelope.attempt,
        item: item.ok_or("missing event outcome")?,
    };
    let mut bytes = serde_json::to_vec(&report).map_err(io::Error::from)?;
    bytes.push(b'\n');
    write_evidence(&directory, "result.json", &bytes)?;
    Ok(report)
}

fn write_evidence(directory: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let mut output = tempfile::NamedTempFile::new_in(directory)?;
    output.write_all(bytes)?;
    output.as_file().sync_all()?;
    output.persist_noclobber(directory.join(name))?;
    #[cfg(unix)]
    File::open(directory)?.sync_all()?;
    Ok(())
}
