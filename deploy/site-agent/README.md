# Linux site print agent service

This optional systemd unit runs the normal `vellum agent run` loop as the
dedicated, unprivileged `vellum-agent` account. It uses outbound HTTPS and the
existing agent journal for recovery. The supplied route, `site-capture`, writes
files only. Scope the test enrollment to that printer ID; no printer or
privilege is required to run the capture profile.

## Provision one enrollment

- On a Linux system with systemd 247 or later, put a verified Vellum CLI at
  `/usr/local/bin/vellum` and use a trusted system curl at `/usr/bin/curl`
  with support for separate PEM client certificate and key files.
  Keep both executables unwritable by the agent. If the installation uses other
  locations, adjust the unit and initialization command together.
- Create a dedicated system user and group named `vellum-agent`, with no
  interactive login and no supplementary groups. Create
  `/var/lib/vellum-agent` and its `captures/` subdirectory, each owned by
  `vellum-agent:vellum-agent` with mode `0700`. Use local persistent storage.
- Put `agent.env` and `routes.json` under `/etc/vellum-agent/`, owned by
  `root:vellum-agent`. Use mode `0750` for that directory and its
  `credentials/` subdirectory. Use mode `0640` for the config files and
  `credentials/bearer`, `credentials/client.pem`, and `credentials/client.key`.
  Keep credentials outside the writable state directory. Put only the
  origin and local agent ID in `agent.env`. Curl verifies the server using
  the system trust store.
- Use the approved HTTPS origin and the same stable local agent ID in the
  environment file and initialization command. Initialize **only a new
  enrollment** that has no unresolved grants. If the journal is lost or
  damaged, stop and recover it or reconcile with the service before proceeding.
  The unit never initializes, truncates, or replaces it on restart.

Run the initial setup as the service account, with a private umask. Substitute
the exact origin and local ID configured above:

```sh
sudo -u vellum-agent sh -c 'umask 077; exec "$@"' sh \
  /usr/local/bin/vellum agent init \
  --journal /var/lib/vellum-agent/journal.jsonl \
  --endpoint https://agent.example.test --agent-id site-a \
  --curl-path /usr/bin/curl \
  --token-file /etc/vellum-agent/credentials/bearer \
  --cert /etc/vellum-agent/credentials/client.pem \
  --key /etc/vellum-agent/credentials/client.key
```

On the approved site host, place `vellum-agent.service` in
`/etc/systemd/system/` as root and use the normal systemd enable/start
procedure. Keep the journal and captures across stops, upgrades, and
credential rotation. `journalctl -u vellum-agent` shows service errors.

## Restart and rotate

Stop the service before replacing the certificate and key together, to avoid
an in-flight read of a mismatched pair. Enroll the new certificate pin for
the **same** principal and tenant/site/agent before cutover. Replace the
credential files at the same paths with the same permissions. Resume the
service with the original origin, local agent ID, and journal; verify
authenticated contact before retiring the old pin. A bearer file can be
replaced atomically on its own; the agent reads it per request.

A stop during possible handoff can leave an unresolved attempt. The agent
reports it as uncertain on recovery and never automatically resends. When
the outcome was already synced, it replays that receipt before claiming
more work. As the service account, inspect the journal while the service is
stopped:

```sh
vellum agent status --journal /var/lib/vellum-agent/journal.jsonl
```

A captured file is not evidence of physical output. To exercise stop and
restart locally without installing a unit, use Python 3 and OpenSSL 3+:

```sh
python3 scripts/check-site-agent-service.py /path/to/vellum --scratch /private/fixture
```
