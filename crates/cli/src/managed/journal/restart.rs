//! Printerless process qualification. No route parser, dispatch or service loop.
use std::{
    cell::Cell,
    env, fs,
    io::Read,
    net::TcpListener,
    process::{self, Command},
    thread,
    time::Duration,
};

use super::*;
use crate::managed::agent;
use formats::OutputFormat;
use ir::Sha256Digest;

const BYTES: &[u8] = b"prepared restart fixture";
const STOP: i32 = 76;
const CHILD: &str = "managed::journal::restart::child";

thread_local! {
    static CUT: Cell<&'static str> = const { Cell::new("") };
}

pub(in crate::managed) fn checkpoint(point: &str) {
    if CUT.get() == point {
        // Exit without unwinding, dropping the file handles or finishing the attempt.
        process::exit(STOP);
    }
}

fn scope(port: u16) -> Scope {
    Scope::Agent {
        endpoint: format!("http://127.0.0.1:{port}"),
        agent_id: "restart-test".into(),
    }
}

fn open_pair(root: &Path, id: Uuid, port: u16) -> Result<Journal> {
    let path = root.join("journal");
    let view = Journal::read(&path)?;
    view.require_scope(&scope(port))?;
    assert_eq!(view.pair()?.id, id);
    assert_eq!(view.pair()?.ledger, root.canonicalize()?.join("ledger"));
    drop(view);
    Journal::load(OpenOptions::new().read(true).write(true).open(path)?, true)
}

#[test]
#[ignore = "only invoked by prepared_restart"]
fn child() -> Result<()> {
    // An unfiltered --include-ignored run also discovers this helper.
    if env::var_os("RESTART_PAIR").is_none() {
        return Ok(());
    }
    let id: Uuid = env::var("RESTART_PAIR")?.parse()?;
    let port = env::var("RESTART_PORT")?.parse()?;
    let root = env::current_dir()?;
    assert_eq!(
        root.file_name().unwrap(),
        format!("vellum-restart-{id}").as_str()
    );
    let fixture = root.parent().unwrap();
    assert_eq!(
        fixture.parent().unwrap().canonicalize()?,
        env::temp_dir().canonicalize()?
    );
    assert!(
        fixture
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("prepared-restart-")
    );
    let mut journal = open_pair(fixture, id, port)?;
    let phase = env::var("RESTART_PHASE")?;
    let job = id.to_string();
    match phase.as_str() {
        "retry" | "ack" => {
            assert_eq!(journal.active_job.as_ref(), Some(&job));
            let result = agent::loopback_receipt(&mut journal, port);
            if phase == "retry" {
                assert!(result.unwrap_err().to_string().contains("HTTP 503"));
            } else {
                result?;
            }
            println!("receipt processed");
            return Ok(());
        }
        "start" => CUT.set("start"),
        "tag" => CUT.set("tag"),
        "capture" => CUT.set("capture"),
        "outcome" => CUT.set("outcome"),
        _ => panic!("unknown checkpoint"),
    }
    journal.preflight_handoff()?;
    journal.append(Event::ClaimKey {
        key: Uuid::new_v4(),
    })?;
    journal.append(Event::Started {
        job_id: job.clone(),
        route: "fixture".into(),
        destination: Destination::CaptureLedger,
        payload: Payload {
            format: OutputFormat::Zpl,
            bytes: BYTES.len(),
            sha256: Sha256Digest::of(BYTES),
        },
        attempt_id: Some(Uuid::new_v4()),
    })?;
    checkpoint("start");
    let outcome = journal.capture_outcome(journal.entry(&job)?, BYTES)?;
    journal.finish(&job, outcome)?;
    checkpoint("outcome");
    panic!("writer missed checkpoint");
}

fn run(root: &Path, id: Uuid, port: u16, phase: &str, code: i32) -> Result<()> {
    let output = Command::new(env::current_exe()?)
        .args(["--ignored", "--exact", CHILD, "--nocapture"])
        .current_dir(root)
        .env("RESTART_PHASE", phase)
        .env("RESTART_PAIR", id.to_string())
        .env("RESTART_PORT", port.to_string())
        .output()?;
    assert_eq!(output.status.code(), Some(code), "{phase}: {output:?}");
    if code == 0 {
        assert!(String::from_utf8_lossy(&output.stdout).contains("receipt processed"));
    }
    Ok(())
}

fn respond(listener: TcpListener, attempt: Uuid, expected: &str, status: u16) -> Vec<u8> {
    let (mut socket, _) = listener.accept().unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(&socket);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert_eq!(
        line,
        format!("PUT /v1/agent/attempts/{attempt}/receipt HTTP/1.1\r\n")
    );
    let mut length = None;
    loop {
        line.clear();
        assert!(reader.read_line(&mut line).unwrap() > 0);
        if line == "\r\n" {
            break;
        }
        if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
            length = Some(n.trim().parse::<usize>().unwrap());
        }
    }
    assert_eq!(length, Some(expected.len()));
    let mut body = vec![0; expected.len()];
    reader.read_exact(&mut body).unwrap();
    assert_eq!(body, expected.as_bytes());
    write!(
        socket,
        "HTTP/1.1 {status} Fixture\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    body
}

#[test]
#[ignore = "explicit printerless station qualification; requires curl"]
fn prepared_restart() -> Result<()> {
    for (cut, tail) in [
        ("start", 0),
        ("tag", TAG_LEN),
        ("capture", TAG_LEN + BYTES.len() as u64),
        ("outcome", TAG_LEN + BYTES.len() as u64),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let tmp = tempfile::Builder::new()
            .prefix("prepared-restart-")
            .tempdir()?;
        let journal = tmp.path().join("journal");
        let ledger = tmp.path().join("ledger");
        File::create_new(&journal)?;
        File::create_new(&ledger)?;
        let id = Journal::prepare_existing(&journal, &ledger, scope(port))?
            .pair()?
            .id;
        let root = tmp.path().join(format!("vellum-restart-{id}"));
        fs::create_dir(&root)?;
        let job = id.to_string();
        run(&root, id, port, cut, STOP)?;
        let start = fs::read(&journal)?;
        let bytes = fs::read(&ledger)?;
        assert_eq!(bytes.len() as u64, HEADER_LEN + tail);
        let view = Journal::read(&journal)?;
        let entry = view.entry(&job)?;
        let attempt = entry.attempt_id.unwrap();
        let key = view.claim_key.unwrap();
        assert_eq!(entry.payload.sha256, Sha256Digest::of(BYTES));
        let captured = cut == "outcome";
        if captured {
            assert_eq!(view.capture(entry)?, BYTES);
        } else {
            assert!(entry.outcome.is_none());
        }
        drop(view);
        assert_eq!(fs::read(&journal)?, start);
        assert_eq!(fs::read(&ledger)?, bytes);
        if captured {
            // Bytes still present but unverifiable: never turn them into a receipt.
            let mut damaged = bytes.clone();
            *damaged.last_mut().unwrap() ^= 1;
            fs::write(&ledger, &damaged)?;
            let mut pending = open_pair(tmp.path(), id, port)?;
            assert!(
                agent::loopback_receipt(&mut pending, port)
                    .unwrap_err()
                    .to_string()
                    .contains("recorded digest")
            );
            drop(pending);
            assert_eq!(fs::read(&ledger)?, damaged);
            assert_eq!(fs::read(&journal)?, start);
            fs::write(&ledger, &bytes)?;
        }
        let expected = if captured {
            r#"{"outcome":"captured"}"#
        } else {
            r#"{"outcome":"uncertain"}"#
        };
        let mut prior = start;
        let mut receipt = None;
        for (phase, status) in [("retry", 503), ("ack", 204)] {
            let socket = listener.try_clone()?;
            let peer = thread::spawn(move || respond(socket, attempt, expected, status));
            run(&root, id, port, phase, 0)?;
            let body = peer.join().unwrap();
            if let Some(first) = receipt.replace(body.clone()) {
                assert_eq!(first, body);
            }
            let after = fs::read(&journal)?;
            assert!(after.starts_with(&prior));
            let suffix = &after[prior.len()..];
            assert_eq!(
                suffix.iter().filter(|&&b| b == b'\n').count(),
                usize::from(status == 204 || !captured)
            );
            prior = after;
            assert_eq!(fs::read(&ledger)?, bytes);
            let view = Journal::read(&journal)?;
            assert_eq!(view.pair()?.id, id);
            assert_eq!(view.claim_key, (status == 503).then_some(key));
            assert_eq!(view.active_job.as_ref(), (status == 503).then_some(&job));
            let entry = view.entry(&job)?;
            assert_eq!(entry.attempt_id, Some(attempt));
            if captured {
                assert_eq!(view.capture(entry)?, BYTES);
            } else {
                assert!(matches!(entry.outcome, Some(Outcome::Uncertain { .. })));
            }
        }
        println!(
            "{cut}: pair={id} attempt={attempt} ledger={} receipt={expected} 503→204",
            bytes.len()
        );
    }
    Ok(())
}

#[test]
#[ignore = "part of printerless station qualification"]
fn prepared_restart_damage() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let journal = tmp.path().join("journal");
    let ledger = tmp.path().join("ledger");
    let saved = tmp.path().join("original");
    File::create_new(&journal)?;
    File::create_new(&ledger)?;
    let id = Journal::prepare_existing(&journal, &ledger, scope(1))?
        .pair()?
        .id;
    OpenOptions::new()
        .append(true)
        .open(&journal)?
        .write_all(b"{\"unix_ms\":")?;
    let torn = fs::read(&journal)?;
    let original = fs::read(&ledger)?;
    assert_eq!(Journal::read(&journal)?.pair()?.id, id);
    assert_eq!(fs::read(&journal)?, torn);
    fs::rename(&ledger, &saved)?;
    assert!(open_pair(tmp.path(), id, 1).is_err());
    assert!(!ledger.exists());
    File::create_new(&ledger)?;
    let other = Pair::prepare(&ledger)?;
    assert_ne!(other.id, id);
    let mismatched = fs::read(&ledger)?;
    for bytes in [&mismatched[..], &original[..3]] {
        fs::write(&ledger, bytes)?;
        assert_eq!(Journal::read(&journal)?.pair()?.id, id);
        assert!(open_pair(tmp.path(), id, 1).is_err());
        assert_eq!(fs::read(&journal)?, torn);
        assert_eq!(fs::read(&ledger)?, bytes);
    }
    assert_eq!(fs::read(&saved)?, original);
    println!("missing, mismatched and truncated ledger held; inspection preserved torn journal");
    Ok(())
}
