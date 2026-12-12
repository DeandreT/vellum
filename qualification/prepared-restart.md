# Prepared capture restart on a Windows station

Use an authorized, named Windows x64 MSVC development station, the pinned
checkout and lockfile, Rust 1.90 or later, and a trusted `curl.exe` on PATH.
Run unprivileged with a private, local NTFS temporary directory. No printer,
service, credentials or existing site journal are inputs. Record the station
name, Windows build, volume/filesystem, source commit and tree, Rust and curl
versions, command output and exit code.

```powershell
hostname
git show -s --format="%H %T"
rustc -Vv
curl.exe --version
cargo test --locked -p cli --bin vellum prepared_restart -- --ignored --nocapture --test-threads=1
if ($LASTEXITCODE -ne 0) { throw "Prepared restart qualification failed" }
```

Require both tests to pass. The writer exits without unwinding after synced
START, after the ledger tag but before payload, after capture sync, and after
synced outcome before acknowledgement. Each case prints the pair, attempt,
ledger length and receipt. The first three must be `uncertain`, the last
`captured`. Separate recovery processes must repeat the same receipt on a
loopback 503 then 204 without another append. The damage control must report
the preserved torn record. The fixture removes its temporary pairs on exit.

This measures process interruption only. It does not establish power-loss
durability, service restart, queue behavior or physical output. Ordinary
Windows managed writes remain disabled.
