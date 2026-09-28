---
milestone: M78-nat-turn-remote
date: 2026-08-03
topic: mesh
status: shipped
patches:
scripts:
  - scripts/m78-nat-turn-remote.sh
  - scripts/m78-cloudflare-mint-and-verify.sh
examples:
prerequisite_milestones:
  - M39-nat-impl-phase2
  - M41-nat-turn-live
followup_milestones:
summary: |
  Closes the "real remote TURN service verification" gap that
  M41-nat-turn-live left open — M41 verified LIVE TURN allocation
  against a LOCAL coturn on 127.0.0.1 (no packet ever left the
  machine); M78 verifies the same handshake against a real remote
  TURN service over the public internet. Ships
  `scripts/m78-nat-turn-remote.sh` — provider-agnostic, reads
  credentials from `M78_REMOTE_TURN_URL` / `M78_REMOTE_TURN_USER` /
  `M78_REMOTE_TURN_CRED`, runs `turnutils_uclient` against them,
  asserts at least one `Received relay addr:` line (the RFC 8656
  §7.2 XOR-RELAYED-ADDRESS the service returns on ALLOCATE). Skips
  cleanly with exit 0 when creds are absent (CI-friendly) or when
  `turnutils_uclient` is not installed. All observed WAN addresses
  are redacted before hitting the summary line.
---
# Milestone 78 — remote TURN allocation verification

Status: **shipped**. Closes the last piece of the M39-nat-impl-phase2
followup queue: real remote TURN reachability.

## Why this exists

M41-nat-turn-live shipped a comprehensive local coturn assertion:
the `buildIceServers` shape assertion, a real ALLOCATE, packet
round-trip through the relay port, and a server-side session log
cross-check. All of it ran on 127.0.0.1 — coturn on loopback, echo
peer on loopback, uclient on loopback — because a public-internet
run needs (a) an operator-provided TURN service with real
credentials and (b) either a public echo peer or willingness to
skip the packet round-trip.

That leaves one thing untested: can the client actually cross a
real NAT to a real remote TURN service and get a real WAN relay
addr back? The M41 loopback path doesn't touch NAT traversal — the
whole stack runs inside the same host. If any of `buildIceServers`,
the TCP/UDP path to a remote TURN endpoint, or the credential
format the driver produces were subtly broken in ways that
loopback masks, we'd only find out in production.

M78 proves the whole path works end-to-end over the public
internet, without needing a public UDP echo peer.

## What ships

* `scripts/m78-nat-turn-remote.sh` — two cases:
  * **Case 1 (shape)** — env line
    `M19_TURN_URLS=<remote-url> M19_TURN_USERNAME=<user>
    M19_TURN_CREDENTIAL=<cred> M19_ICE_RELAY_ONLY=1` produces the
    exact `RTCIceServer[]` + `iceTransportPolicy: 'relay'` shape the
    driver passes to `new RTCPeerConnection`. Same assertion as M41
    case 1; the only variable is the URL is remote rather than
    `127.0.0.1`.
  * **Case 2 (LIVE)** — runs `turnutils_uclient` against the remote
    service with the operator credentials; asserts at least one
    `Received relay addr: <WAN-IP>:<PORT>` line in the uclient log
    (the RFC 8656 §7.2 XOR-RELAYED-ADDRESS surfaced on the ALLOCATE
    response). Proves service reachability + credential validity +
    NAT-traversal path from the runner to the service in one
    assertion.

* `.github/workflows.disabled/nat-turn-remote.yml` — workflow that
  invokes the script with credentials threaded through from repo
  secrets (`M78_REMOTE_TURN_URL_SECRET`,
  `M78_REMOTE_TURN_USER_SECRET`, `M78_REMOTE_TURN_CRED_SECRET`).
  Gated on manual dispatch — remote-TURN quotas cost real money on
  every provider so scheduled runs are opt-in per invocation.

## What this deliberately does NOT prove

* **Packet round-trip via the relay.** A round-trip assertion needs
  a public UDP-reachable peer that echoes back through the relay
  port. That means either a second VPS on standby (op cost + latency
  variance) or a public UDP echo service that isn't reliably
  available in 2026 (the traditional ones are decommissioned). The
  ALLOCATE assertion is a strong enough proof of remote-TURN
  reachability without it — if ALLOCATE succeeds, the RFC 8656
  ChannelBind/Send path from the same client is a mechanical
  follow-on that M41's loopback run already covered.

* **Browser-side allocation against the same remote service.** The
  M19 mesh demo covers the browser side by pointing at the same
  URL + credentials; this script uses `turnutils_uclient` as the
  minimal-dependency client that proves the network path without a
  browser in the loop.

## Provider shortlist

The script is provider-agnostic. Options that were live in
2026-08 and known to work with the standard long-term-auth flow:

| Provider | Free tier | Signup |
| :--- | :--- | :--- |
| Cloudflare Realtime | Generous free tier | Cloudflare dashboard → Realtime → TURN service. Produces per-call time-limited creds; the workflow calls the REST-auth mint endpoint once per run. |
| Twilio Network Traversal Service | Small free trial credit | Twilio console → NAT traversal. Longer-lived creds via REST-auth. |
| Xirsys | ~500 MB/month free | xirsys.com → account → TURN credentials. Simple `turn:host:port` + username + credential. |
| Self-hosted coturn on a VPS | Whatever the VPS costs (~$5/mo) | `apt install coturn` on a Debian VPS, `--user=<user>:<pass> --realm=<domain> --external-ip=<vps-ip>`. Long-term-auth. Fully in the operator's control. |
| Metered Open Relay Project | Historically free (public test creds) | Marked decommissioned as of 2026-08 — DNS resolves but endpoints refuse connections. Do not use. |

Whichever provider the maintainer picks, the mechanics are the same:
set the three env vars, run the script.

## Cloudflare Realtime setup (verified path)

Cloudflare Realtime is the free-tier provider this milestone was
verified against. The setup is a one-time dashboard flow +
persistent secrets:

1. Sign in at https://dash.cloudflare.com and open the account's
   Realtime → TURN service page.
2. Click **Create TURN token**, name it (e.g.
   `zenoh-wasm-m78-nat-turn-remote`), save.
3. Cloudflare shows the **Token ID** and **API Token** *once* on
   the confirmation screen. Save both — the API token cannot be
   retrieved after leaving that page. If lost, delete and recreate
   the key.
4. Set the two values as repo secrets:

        gh secret set CF_TURN_KEY_ID    --repo <owner>/<repo>
        gh secret set CF_TURN_KEY_TOKEN --repo <owner>/<repo>

5. The workflow `.github/workflows.disabled/nat-turn-remote.yml`
   reads both secrets and dispatches
   `scripts/m78-cloudflare-mint-and-verify.sh`, which:
   * POSTs to `rtc.live.cloudflare.com/v1/turn/keys/<ID>/credentials/generate`
     with the durable key token to mint a 600-second TTL
     username/credential pair.
   * Selects the TCP/3478 URL from the returned iceServers list
     (see the helper's header comment for the fallback order and
     the rationale for preferring TCP over UDP/TLS in CI).
   * Exports `M78_REMOTE_TURN_URL/USER/CRED` and execs the generic
     `scripts/m78-nat-turn-remote.sh`.

The mint response and the short-lived credentials never touch
disk; only the durable key token lives in the repo-secret store.

## Verified live

The end-to-end path was exercised locally against Cloudflare
Realtime on 2026-08-03 and produced:

    [m78-cf] mint OK — url=turn:<redacted>:3478?transport=tcp ttl=600s
    [m78-e2e] case 1: env → remote-TURN relay-only iceServers + iceTransportPolicy shape
      ok   shape-remote-relay-only
    [m78-e2e] case 2: LIVE — real ALLOCATE against remote TURN service
      ok   live-remote-alloc
           relay-addr surfaces: 3 (expected >= 1)
           first relay-addr line (redacted): 0: (18446744073709551615): INFO: IPv4. Received relay addr: <WAN-IP>:<PORT>
    m78-nat-turn-remote: 2/2 cases pass (1 shape + 1 live remote ALLOCATE)

The `Received relay addr` line is the RFC 8656 §7.2 XOR-RELAYED-
ADDRESS Cloudflare returned on the ALLOCATE response — proof that
the whole client → NAT → Cloudflare edge → relay-port-assignment
path works from the developer machine over the public internet.
The `create perm` and `refresh` lines in the uclient log further
confirm CreatePermission and Allocation Refresh both succeed.

## Local run

    export M78_REMOTE_TURN_URL=turn:your-provider.example:3478
    export M78_REMOTE_TURN_USER=<username>
    export M78_REMOTE_TURN_CRED=<credential>
    scripts/m78-nat-turn-remote.sh

Expected on a green run:

    [m78-e2e] case 1: env → remote-TURN relay-only iceServers + iceTransportPolicy shape
      ok   shape-remote-relay-only
    [m78-e2e] case 2: LIVE — real ALLOCATE against remote TURN service
      ok   live-remote-alloc
           relay-addr surfaces: 1 (expected >= 1)
           first relay-addr line (redacted): <timestamp> ... Received relay addr: <WAN-IP>:<PORT>
    m78-nat-turn-remote: 2/2 cases pass (1 shape + 1 live remote ALLOCATE)

## CI wiring

`.github/workflows.disabled/nat-turn-remote.yml` fires on manual
dispatch only (no `push`/`schedule`). Rationale:

* Remote TURN quota is metered on every provider; a per-push run
  would burn free-tier allowance on every commit noise-of-life.
* The scheduled `nightly-status.yml` roll-up already covers the
  loopback-coturn variant via `cross-browser.yml`'s TURN cases.
  Remote-TURN reachability changes on the order of days-to-months
  (provider outages, credential rotation), not per commit — a
  manual "run this when I suspect the provider drifted" cadence
  matches the signal.

The workflow reads three repo secrets:
`M78_REMOTE_TURN_URL_SECRET`, `M78_REMOTE_TURN_USER_SECRET`,
`M78_REMOTE_TURN_CRED_SECRET`. If any is unset the script's SKIP
path fires and the run exits 0 with a "no creds" line — repos
without the secrets provisioned get a green no-op rather than a
red run.

## Secrets hygiene

* Credentials never appear in stdout or any committed log — they
  exist only in `process.env` and in the `turnutils_uclient` argv
  (exec-only, not printed by the script).
* The observed relay IP is a real WAN address belonging to the TURN
  provider. It is REDACTED to `<WAN-IP>:<PORT>` before hitting the
  summary line via a v4-dotted-quad regex.
* The raw uclient log stays in the ephemeral `$LOG_DIR` (mktemp'd
  outside the repo) — never commit or paste it into a public doc
  without re-running the redactor.
* The URL host is also redacted in shape-case output (`<TURN-URL>`)
  — not a secret, but keeps this doc + committed transcripts free of
  the provider host name.

## Interaction with M41-nat-turn-live

M78 is additive to M41; M41's script still runs and still proves the
loopback path exactly as before. In CI the two are independent:

* `m41-nat-turn-local.sh` — runs on every PR / push via the existing
  cross-browser matrix; needs coturn on the runner but no secrets.
* `m78-nat-turn-remote.sh` — runs on manual dispatch of the M78
  workflow; needs coturn on the runner AND repo secrets.

The M41 signal is faster and free; M78 is the pre-release smoke
test that catches remote-service or credential-format regressions
before they hit a browser user.
