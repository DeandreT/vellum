use std::{
    fs::File,
    io::{self, Read, Write},
    net::{IpAddr, SocketAddr, ToSocketAddrs},
    path::Path,
    time::Duration,
};

use formats::{Compiled, MAX_INPUT_BYTES};
use spooler::{PrintError, PrintJob, RAW_PORT, Receipt, Tcp9100, Transport};

pub fn read_label(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_INPUT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(io::Error::other("File exceeds the 64 MiB import limit."));
    }
    Ok(bytes)
}

// The notice can follow the user out of Advanced. Keep the full location
// in the export panel's editable path field.
pub fn saved_notice(path: &Path) -> String {
    format!(
        "Saved {}",
        path.file_name().unwrap_or_default().to_string_lossy()
    )
}

pub fn export(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    temporary
        .persist_noclobber(path)
        .map_err(|error| error.error)?;
    Ok(())
}

pub fn print(compiled: &Compiled, target: &str) -> Result<Receipt, PrintError> {
    let job = PrintJob::new(compiled)?;
    let target = target.trim();
    if target.is_empty() {
        return Err(PrintError::Open(io::Error::other(
            "Enter a printer host or IP address.",
        )));
    }
    let addr = resolve(target).map_err(PrintError::Open)?;
    Tcp9100 {
        address: addr,
        timeout: Duration::from_secs(5),
    }
    .submit(&job)
}

fn resolve(target: &str) -> io::Result<SocketAddr> {
    if let Ok(addr) = target.parse::<SocketAddr>() {
        return Ok(addr);
    }
    let ip = target
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(target);
    if let Ok(ip) = ip.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, RAW_PORT));
    }
    let mut addresses = if target.contains(':') {
        target.to_socket_addrs()?
    } else {
        (target, RAW_PORT).to_socket_addrs()?
    };
    addresses
        .next()
        .ok_or_else(|| io::Error::other("host did not resolve"))
}

#[cfg(test)]
mod tests {
    use std::{net::TcpListener, thread};

    use editor::studio::{Sample, Studio};
    use formats::OutputFormat;

    use super::*;

    #[test]
    fn desktop_print_action_sends_the_exact_compiled_draft_to_loopback() {
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = socket.local_addr().unwrap();
        assert_eq!(resolve("127.0.0.1").unwrap().port(), RAW_PORT);
        let compiled = Studio::new(Sample::Carton)
            .unwrap()
            .render(OutputFormat::Zpl)
            .unwrap();
        let receiver = thread::spawn(move || {
            let (mut peer, _) = socket.accept().unwrap();
            peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut bytes = Vec::new();
            peer.read_to_end(&mut bytes).unwrap();
            bytes
        });
        let receipt = print(&compiled, &address.to_string()).unwrap();
        assert_eq!(receipt.sha256, compiled.sha256);
        assert_eq!(receiver.join().unwrap(), compiled.bytes);
    }

    #[test]
    fn desktop_export_writes_new_file_and_preserves_existing_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("label.zpl");
        export(&path, b"^XA^XZ").unwrap();
        assert!(export(&path, b"replacement").is_err());
        assert_eq!(std::fs::read(path).unwrap(), b"^XA^XZ");
    }
}
