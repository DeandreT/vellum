use std::{
    fs::File,
    io::{self, Read},
    net::IpAddr,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use rumqttc::{
    Client as MqttClient, Connection, Event, MqttOptions, Outgoing, Packet, QoS, RecvTimeoutError,
    SubscribeReasonCode, Transport,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use ureq::http::Uri;

use crate::{BatchError, Client, ItemReport, Mapping, Outcome, SourceValue, snapshot::Snapshot};

use super::{Batch, MAX_ROW_BYTES, json::JsonRecord};

const MAX_PACKET_BYTES: usize = 72 * 1024;
const CONFIG_LIMIT: usize = 64 * 1024;
const CONTROL_TIMEOUT: Duration = Duration::from_secs(5);

pub struct MesMqtt<'a> {
    pub broker: &'a str,
    pub client_id: &'a str,
    pub topic: &'a str,
    pub ca: Option<&'a Path>,
    pub credentials: Option<(&'a str, &'a str)>,
    pub mapping: &'a Path,
    pub archive: &'a Path,
    pub wait: Duration,
}

#[derive(Debug, Error)]
pub enum MesError {
    #[error("invalid MES configuration: {0}")]
    Configuration(&'static str),
    #[error("MES MQTT {0} failed or timed out")]
    Broker(&'static str),
    #[error("MES archive I/O: {0}")]
    Archive(#[from] io::Error),
    #[error("invalid MES archive metadata: {0}")]
    Metadata(#[from] serde_json::Error),
    #[error(transparent)]
    Intake(#[from] BatchError),
}

#[derive(Serialize)]
pub struct MesReceipt {
    pub archive: PathBuf,
    pub topic: String,
    pub broker_duplicate: bool,
    pub sequence: Option<i64>,
    #[serde(flatten)]
    pub item: ItemReport,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Delivery {
    topic: String,
    qos_one: bool,
    retained: bool,
    duplicate: bool,
}

/// Process at most one delivery using a dedicated persistent MQTT 3.1.1 session.
pub fn submit_mes_mqtt(
    client: &Client,
    settings: MesMqtt<'_>,
) -> Result<Option<MesReceipt>, MesError> {
    let options = mqtt_options(&settings)?;
    let mapping_bytes = read_bounded(settings.mapping, CONFIG_LIMIT)?;
    let mapping = read_mapping(&mapping_bytes)?;
    if !settings.archive.is_dir() {
        return Err(MesError::Configuration(
            "use an existing private archive directory",
        ));
    }

    let (broker, mut connection) = MqttClient::new(options, 4);
    let deadline = Instant::now() + CONTROL_TIMEOUT;
    match receive(&mut connection, deadline, "connect")? {
        Some(Event::Incoming(Packet::ConnAck(_))) => (),
        _ => return Err(MesError::Broker("connect")),
    }
    broker
        .try_subscribe(settings.topic, QoS::AtLeastOnce)
        .map_err(|_| MesError::Broker("subscribe"))?;

    // A resumed session can deliver queued events before the new SUBACK.
    let mut early = None;
    loop {
        match receive(&mut connection, deadline, "subscribe")? {
            Some(Event::Incoming(Packet::SubAck(ack))) => {
                if ack.return_codes != [SubscribeReasonCode::Success(QoS::AtLeastOnce)] {
                    return Err(MesError::Broker("QoS 1 subscription"));
                }
                break;
            }
            Some(Event::Incoming(Packet::Publish(event))) if early.is_none() => early = Some(event),
            Some(_) => (),
            None => return Err(MesError::Broker("subscribe")),
        }
    }
    let event = match early {
        Some(event) => event,
        None => {
            let deadline = Instant::now() + settings.wait;
            loop {
                match receive(&mut connection, deadline, "receive")? {
                    Some(Event::Incoming(Packet::Publish(event))) => break event,
                    Some(_) => (),
                    None => return Ok(None),
                }
            }
        }
    };
    if event.topic != settings.topic {
        return Err(MesError::Broker(
            "unexpected topic on the dedicated session",
        ));
    }
    let delivery = Delivery {
        topic: event.topic.clone(),
        qos_one: event.qos == QoS::AtLeastOnce,
        retained: event.retain,
        duplicate: event.dup,
    };
    let directory = tempfile::Builder::new()
        .prefix("mes-")
        .tempdir_in(settings.archive)?
        .keep();
    retain_bytes(&directory.join("event.json"), &event.payload)?;
    retain_bytes(&directory.join("mapping.json"), &mapping_bytes)?;
    retain_bytes(
        &directory.join("delivery.json"),
        &serde_json::to_vec(&delivery)?,
    )?;
    #[cfg(unix)]
    File::open(settings.archive)?.sync_all()?;

    let outcome = directory.join("outcome.json");
    let receipt = process(
        client,
        &mapping,
        directory,
        delivery,
        &event.payload,
        Snapshot::new(&outcome)?,
    )?;
    if event.qos == QoS::AtLeastOnce && !matches!(receipt.item.outcome, Outcome::Unconfirmed { .. })
    {
        broker
            .try_ack(&event)
            .map_err(|_| MesError::Broker("acknowledge"))?;
        let deadline = Instant::now() + CONTROL_TIMEOUT;
        loop {
            match receive(&mut connection, deadline, "acknowledge")? {
                Some(Event::Outgoing(Outgoing::PubAck(id))) if id == event.pkid => break,
                Some(_) => (),
                None => return Err(MesError::Broker("acknowledge")),
            }
        }
    }
    Ok(Some(receipt))
}

/// Replay the retained payload and its exact mapping without subscribing or acknowledging.
pub fn replay_mes_event(
    client: &Client,
    directory: &Path,
    report: &Path,
) -> Result<MesReceipt, MesError> {
    let delivery = serde_json::from_slice(&read_bounded(
        &directory.join("delivery.json"),
        CONFIG_LIMIT,
    )?)?;
    let mapping = read_mapping(&read_bounded(
        &directory.join("mapping.json"),
        CONFIG_LIMIT,
    )?)?;
    let payload = read_bounded(&directory.join("event.json"), MAX_PACKET_BYTES)?;
    process(
        client,
        &mapping,
        directory.to_owned(),
        delivery,
        &payload,
        Snapshot::new(report)?,
    )
}

fn process(
    client: &Client,
    mapping: &Mapping,
    directory: PathBuf,
    delivery: Delivery,
    bytes: &[u8],
    mut output: Snapshot<'_>,
) -> Result<MesReceipt, MesError> {
    let record = (bytes.len() <= MAX_ROW_BYTES)
        .then(|| serde_json::from_slice::<JsonRecord>(bytes).ok())
        .flatten();
    let get = |name: &str| record.as_ref()?.get(name);
    let sequence = match get("sequence") {
        Some(SourceValue::Integer(sequence)) if sequence > 0 => Some(sequence),
        _ => None,
    };
    let order = get("work_order_id").and_then(SourceValue::text);
    let expected = order
        .zip(sequence)
        .filter(|(order, _)| identifier(order, 64))
        .map(|(order, sequence)| format!("{order}:{sequence}"));
    let issue = if !delivery.qos_one || delivery.retained {
        Some("MES requires a non-retained QoS 1 event")
    } else if bytes.len() > MAX_ROW_BYTES {
        Some("MES event exceeds 64 KiB")
    } else if record.is_none() {
        Some("expected a flat JSON object with unique scalar fields")
    } else if expected.is_none()
        || get("event_id").and_then(SourceValue::text) != expected.as_deref()
    {
        Some("expected event_id to match work_order_id and a positive integer sequence")
    } else {
        None
    };
    let mut report = None;
    Batch::new(client, mapping, |item| {
        report = Some(item);
        Ok(())
    })
    .item(1, get, issue)?;
    let receipt = MesReceipt {
        archive: directory,
        topic: delivery.topic,
        broker_duplicate: delivery.duplicate,
        sequence,
        item: report.ok_or_else(|| io::Error::other("missing MES outcome"))?,
    };
    let mut bytes = serde_json::to_vec(&receipt)?;
    bytes.push(b'\n');
    output.copy(bytes.as_slice(), bytes.len() as u64)?;
    output.publish()?;
    Ok(receipt)
}

fn mqtt_options(settings: &MesMqtt<'_>) -> Result<MqttOptions, MesError> {
    let invalid_url =
        MesError::Configuration("use mqtts://host[:port] with --ca, or mqtt://loopback[:port]");
    let uri = settings
        .broker
        .parse::<Uri>()
        .map_err(|_| MesError::Configuration("invalid MQTT broker address"))?;
    let authority = uri
        .authority()
        .ok_or(MesError::Configuration("missing MQTT broker host"))?;
    let host = authority.host().trim_matches(['[', ']']);
    let tls = uri.scheme_str() == Some("mqtts");
    let loopback = host.parse::<IpAddr>().is_ok_and(|host| host.is_loopback());
    if !(tls || uri.scheme_str() == Some("mqtt") && loopback)
        || authority.as_str().contains('@')
        || uri.path() != "/"
        || uri.query().is_some()
        || settings.broker.contains('#')
        || tls != settings.ca.is_some()
    {
        return Err(invalid_url);
    }
    if !identifier(settings.client_id, 64)
        || settings.topic.len() > 256
        || !settings.topic.split('/').all(|part| identifier(part, 64))
        || !(Duration::from_secs(1)..=Duration::from_secs(30)).contains(&settings.wait)
    {
        return Err(MesError::Configuration(
            "invalid MQTT client name, literal topic or wait",
        ));
    }
    let port = uri.port_u16().unwrap_or(if tls { 8883 } else { 1883 });
    let mut options = MqttOptions::new(settings.client_id, host, port);
    options
        .set_clean_session(false)
        .set_keep_alive(Duration::from_secs(60))
        .set_manual_acks(true)
        .set_max_packet_size(MAX_PACKET_BYTES, MAX_PACKET_BYTES);
    if let Some(ca) = settings.ca {
        options.set_transport(Transport::tls(read_bounded(ca, CONFIG_LIMIT)?, None, None));
    }
    if let Some((user, password)) = settings.credentials {
        if user.is_empty() || user.len() > 256 || password.is_empty() || password.len() > 4096 {
            return Err(MesError::Configuration("invalid MQTT credentials"));
        }
        options.set_credentials(user, password);
    }
    Ok(options)
}

fn receive(
    connection: &mut Connection,
    deadline: Instant,
    phase: &'static str,
) -> Result<Option<Event>, MesError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Ok(None);
    }
    match connection.recv_timeout(remaining) {
        Ok(Ok(event)) => Ok(Some(event)),
        Err(RecvTimeoutError::Timeout) => Ok(None),
        _ => Err(MesError::Broker(phase)),
    }
}

fn identifier(value: &str, limit: usize) -> bool {
    !value.is_empty()
        && value.len() <= limit
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn read_mapping(bytes: &[u8]) -> Result<Mapping, MesError> {
    let mapping = Mapping::from_reader(bytes).map_err(BatchError::from)?;
    if mapping.item_key_column() != "event_id" {
        return Err(MesError::Configuration("item_key_column must be event_id"));
    }
    Ok(mapping)
}

fn read_bounded(path: &Path, max: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take((max + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file exceeds input limit",
        ));
    }
    Ok(bytes)
}

fn retain_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut snapshot = Snapshot::new(path)?;
    snapshot.copy(bytes, bytes.len() as u64)?;
    snapshot.publish()?;
    Ok(())
}
