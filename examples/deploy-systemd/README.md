# systemd unit — `wasm-continuity` envelope receiver

Runs `wasm-continuity-example-service-runner` as a plain native process
under systemd. Same binary, same environment-variable knobs as the
Docker Compose example.

## Install

Build and drop the binary somewhere on `$PATH`:

    cargo install --path crates/wasm-continuity-example-service-runner \
                  --root /usr/local
    # binary now at /usr/local/bin/wasm-continuity-service-runner

Create the service user:

    sudo useradd --system --home-dir /var/lib/wasm-continuity \
                 --shell /usr/sbin/nologin wcs

Copy the unit into place:

    sudo cp examples/deploy-systemd/wasm-continuity.service \
            /etc/systemd/system/
    sudo systemctl daemon-reload

## Enable and start

    sudo systemctl enable --now wasm-continuity.service

## Check status

    sudo systemctl status wasm-continuity.service
    sudo journalctl -u wasm-continuity.service -f

The service prints its listen addresses, envelope directory, and
audit log path to stderr on startup — visible via `journalctl`. Two
sockets come up: `WCS_BIND_ADDR` for `/handoff` and
`WCS_ADMIN_BIND_ADDR` for `/healthz` + `/metrics`. The default admin
bind is `127.0.0.1:9090` so metrics are only reachable to node-local
scrapers unless you override it.

## Where things land

- Envelopes: `/var/lib/wasm-continuity/envelopes/<workload-id>.envelope`
  (created via `StateDirectory=wasm-continuity`)
- Audit log: `/var/log/wasm-continuity/audit.jsonl`
  (created via `LogsDirectory=wasm-continuity`)
- stdout/stderr: the systemd journal (`journalctl -u
  wasm-continuity.service`)
- The audit JSONL is separate from the journal — tail it directly if a
  log aggregator wants structured events:

      sudo tail -f /var/log/wasm-continuity/audit.jsonl

## Reconfigure

Override the environment via a drop-in:

    sudo systemctl edit wasm-continuity.service

Add for example:

    [Service]
    Environment=WCS_BIND_ADDR=127.0.0.1:8080
    Environment=WCS_ADMIN_BIND_ADDR=0.0.0.0:9090

Then `sudo systemctl restart wasm-continuity.service`.

## Sandboxing notes

The unit hardens the process with the standard systemd defaults
(`ProtectSystem=strict`, `NoNewPrivileges`, syscall filter,
`MemoryDenyWriteExecute`). If you extend the binary to spawn helper
processes or open additional filesystem paths, relax the corresponding
directives (`ReadWritePaths=`, `SystemCallFilter=`) before restarting.
