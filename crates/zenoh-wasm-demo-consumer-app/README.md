# zenoh-wasm-demo-consumer-app (M9)

A realistic demo consumer for `@tegmentum/zenoh-wasm`: a multi-user
**presence board**. This is Milestone 9 of the zenoh-wasm project —
the "does a first-time consumer actually get value out of this
package?" test.

The point of this crate is **the friction record**, not the app
itself. See [`../../docs/milestone-9-demo-app.md`](../../docs/milestone-9-demo-app.md)
for what a first-time consumer bumped into.

## What it does

**Original design** (before we hit friction — see
[`docs/milestone-9-demo-app.md`](../../docs/milestone-9-demo-app.md)
#1): N simulated users each open a Zenoh client session, publish
heartbeats, and expose a profile queryable. A browser page enumerates
them via query + subscribes to their beats.

**As-shipped design:** cross-session pub/sub is broken in the
wrapper today, so the browser opens ONE session and simulates all
users itself via Zenoh's local-echo fast path. Node-side publishers
still spawn (they exercise session-open in Node) but their beats
never reach the browser today.

```
┌──────────────┐   ext/ws       ┌────────────┐   ext/ws       ┌──────────────┐
│ publisher    │───put(hb)─────▶│            │◀───put(hb)─────│ browser      │
│  (node ×N)   │                │   zenohd   │                │ (single page)│
│              │                │  (router)  │                │ (LOCAL SIM)  │
│ queryable    │◀── query ──────│            │────query───────│              │
│  profile     │─── reply ─────▶│            │◀── reply ──────│              │
└──────────────┘                └────────────┘                └──────────────┘
       │                              │                              ▲
       │                              X                              │
       │       cross-session routing broken (friction #1)            │
       └──────────────────── never delivers ────────────────────────┘

┌──────────────────────────────────────────────────────────────────────┐
│  Browser (one Zenoh session, LOCAL_SIM=1 default)                   │
│                                                                      │
│  put(presence/alice/beat) ──┐                                        │
│  put(presence/bob/beat)   ──┼─▶ Zenoh local-echo path ─▶ sub gets    │
│  put(presence/carol/beat) ──┘                            all beats,  │
│                                                          renders tiles│
│  declare_queryable(presence/*/profile) + get(same key)               │
│    → query→reply round-trip on the same session                      │
└──────────────────────────────────────────────────────────────────────┘
```

Each tile shows:
- Display name + user id.
- Time since last heartbeat.
- Latest heartbeat sequence number.
- Online/offline status transitions.

Tiles fade to yellow after 6 s without a heartbeat (stale), red after
15 s (offline), and hide after 60 s of continuous offline.

## Quick start

```sh
# 1. Build the wrapper (produces dist/):
cd ../zenoh-wasm-npm-package && npm install
npx tsc -p tsconfig.json --noEmitOnError false      # (see friction #1)

# 2. Build zenohd (release, ~2 min):
cargo build --release --package zenohd \
    --manifest-path ../../upstream/zenoh/Cargo.toml

# 3. Install this crate + start the whole stack:
cd ../zenoh-wasm-demo-consumer-app
npm install
node server/orchestrator.mjs
```

Then open in a JSPI-capable browser:

```
http://127.0.0.1:8090/?ws=ws://127.0.0.1:7453/
```

## Turnkey e2e

```sh
bash ../../scripts/m9-demo-app-e2e.sh
```

Starts the whole stack + drives Firefox headless + asserts a tile
count > 0. Should print `demo-consumer-app roundtrip OK`.

## Layout

```
crates/zenoh-wasm-demo-consumer-app/
├── package.json               # file: dep on ../zenoh-wasm-npm-package
├── README.md                  # you are here
├── server/
│   ├── publisher.mjs          # one simulated user per Node process
│   └── orchestrator.mjs       # zenohd + N publishers + static server
└── public/
    ├── index.html             # importmap + tile-grid layout
    └── app.js                 # subscribe + get + render
```

## Env vars

`server/orchestrator.mjs`:

| Var | Default | Meaning |
|---|---|---|
| `ZENOHD_BIN` | `../../upstream/zenoh/target/release/zenohd` | zenohd binary |
| `WS_PORT`    | `7453` | zenohd `ws/` port |
| `HTTP_PORT`  | `8090` | static server port |
| `USERS`      | `4` | number of simulated users |
| `USER_NAMES` | `alice,bob,carol,dave,eve,frank,grace,heidi` | display-name list (comma-sep) |
| `RATE_HZ`    | `1` | heartbeat rate per user |
| `SKIP_ZENOHD`| unset | if set, don't start zenohd |

`server/publisher.mjs` (usually the orchestrator wires these):

| Flag | Meaning |
|---|---|
| `--user <id>` | user id (default `anon`) |
| `--display-name <name>` | shown in the tile (default `<id>`) |
| `--router <url>` | zenoh router (default `$ZENOH_WS_URL`) |
| `--rate <hz>` | heartbeats per second (default `1`) |
