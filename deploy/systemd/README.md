# wasmos-httpd — systemd

A hardened systemd unit for running `wasmos http serve` as a
long-lived service under a dedicated unprivileged account.

## Layout

| Path | What it is |
|---|---|
| `wasmos-httpd.service` | The unit. Type=simple, `Restart=on-failure`. |
| `wasmos-httpd.env`     | Example EnvironmentFile (RUST_LOG, WASMOS_*). |
| `install.sh`           | Idempotent installer: user, dirs, unit, daemon-reload. |

## Prerequisites

- systemd >= 235 (Debian 10+, RHEL 8+, Ubuntu 18.04+). Some hardening
  directives (`ProtectProc=`, `ProcSubset=`, `ProtectClock=`) require
  systemd >= 247; drop them if you're on an older release.
- `/usr/local/bin/wasmos` is the binary — install it however you build
  it (cargo build, downstream .deb/.rpm, ansible file copy — the unit
  doesn't care).
- A `.wasm` component at `/var/lib/wasmos/app.wasm`, owned by
  `wasmos:wasmos`.

## Install

```bash
# From this directory:
sudo ./install.sh

# Drop your component in place:
sudo install -m 0640 -o wasmos -g wasmos \
    ./target/wasm32-wasip2/release/wasmos_app_axum.wasm \
    /var/lib/wasmos/app.wasm

# Bring it up:
sudo systemctl enable --now wasmos-httpd
```

## Inspect

```bash
# Current state.
systemctl status wasmos-httpd

# Live logs.
journalctl -u wasmos-httpd -f

# Just the last boot's logs, most recent first.
journalctl -u wasmos-httpd -b -r

# What each hardening directive gives you (score is 0.0 best,
# 10.0 worst — under 3.0 is the target for this kind of daemon).
systemd-analyze security wasmos-httpd
```

## Configuration

Edit `/etc/wasmos/wasmos-httpd.env` and `systemctl restart
wasmos-httpd`. See the file's comments — RUST_LOG, WASMOS_PROXY_UPSTREAM,
and friends are all keyed there so operators don't have to touch the
unit file itself.

To change the ExecStart (different subcommand — `gateway`, `serve-duplex`,
`registry serve`, or extra flags like `--routes`, `--metrics-listen`),
create a drop-in:

```bash
sudo systemctl edit wasmos-httpd
```

```ini
[Service]
ExecStart=
ExecStart=/usr/local/bin/wasmos http gateway /var/lib/wasmos/app.wasm \
    --listen 0.0.0.0:8080 \
    --metrics-listen 127.0.0.1:9090
```

The empty `ExecStart=` clears the base unit's value; systemd requires
this before you can set a replacement.

## TLS

Cert file convention (matches what the unit's env-file and hardening
allow):

```
/etc/wasmos/tls/fullchain.pem     # PEM cert chain, leaf first
/etc/wasmos/tls/privkey.pem       # PKCS8 or SEC1 private key, mode 0640, root:wasmos
```

Then drop-in:

```ini
[Service]
ExecStart=
ExecStart=/usr/local/bin/wasmos http serve /var/lib/wasmos/app.wasm \
    --listen 0.0.0.0:8443 \
    --tls-cert /etc/wasmos/tls/fullchain.pem \
    --tls-key  /etc/wasmos/tls/privkey.pem

# ProtectSystem=strict makes /etc read-only for the process — that's
# fine for reading certs. If you use certbot or a hook to rotate
# them, the rotation writes as root, then a SIGHUP to wasmos-httpd
# triggers an in-process reload (KillSignal=SIGTERM in the base
# unit is set precisely so systemctl stop doesn't collide with that
# reload path).
```

Rotation flow, once cert-reload lands in the binary:

```bash
# certbot renew (or your rotation of choice) writes new files, then:
systemctl kill --signal=SIGHUP wasmos-httpd
# No restart, no dropped connections; new TCP accepts pick up the
# new chain, in-flight TLS sessions finish on the old one.
```

## Uninstall

```bash
sudo systemctl disable --now wasmos-httpd
sudo rm /etc/systemd/system/wasmos-httpd.service
sudo systemctl daemon-reload
# Optional — nukes state + env + logs.
sudo rm -rf /etc/wasmos /var/lib/wasmos
sudo userdel wasmos && sudo groupdel wasmos
```

## Validation performed

- `systemd-analyze` was **not available** on the authoring host
  (macOS). The unit was reviewed manually against `systemd.unit(5)`,
  `systemd.service(5)`, and `systemd.exec(5)`.
- The known-thorny directives — `MemoryDenyWriteExecute` (must be
  `no` for wasmtime's JIT), `SystemCallFilter` (allow-list with
  targeted denies), and `KillSignal=SIGTERM` (reserving SIGHUP for
  the cert-reload path) — are all called out inline in the unit.
- Run `systemd-analyze verify /etc/systemd/system/wasmos-httpd.service`
  on your first install to catch any distro-specific parse errors
  before enabling the unit.
