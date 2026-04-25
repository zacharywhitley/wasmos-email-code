# Host Service API

## Overview

The host service exposes an authenticated HTTP API for machine lifecycle management. Every operation goes through the admission pipeline before touching host resources.

## Endpoints

### POST /machines

Start a new machine instance.

**Request:**

```json
{
  "machine": {
    "image": "wasmmachine://machines/claude-code",
    "snapshot": "wasmmachine://snapshots/shell-ready",
    "target": "x86-linux"
  },
  "resources": {
    "cpu": "2",
    "memory": "2GiB",
    "disk": "20GiB",
    "network": "egress-restricted"
  },
  "attachments": {
    "filesystem": [],
    "secrets": [{ "name": "llm", "scope": "llm:anthropic" }],
    "projections": [],
    "tools": ["jq", "ripgrep", "git"]
  },
  "policy": {
    "trust": "strict",
    "duration": "2h",
    "egress": ["api.anthropic.com"],
    "snapshot_on_exit": true
  }
}
```

**Response (admitted):**

```json
{
  "machine_id": "blake3:9f3a7c12...",
  "instance_id": "wm-0001",
  "state": "admitted",
  "control_url": "https://host01/machines/wm-0001",
  "console_url": null,
  "snapshot_url": null
}
```

**Response (denied):**

```json
{
  "machine_id": "",
  "instance_id": "",
  "state": "denied",
  "control_url": null,
  "console_url": null,
  "snapshot_url": null
}
```

The denial reason is in the admission outcome, not the start response. Query the admission decisions for detail.

### GET /machines/{id}

Get instance status.

```json
{
  "instance_id": "wm-0001",
  "machine_id": "blake3:9f3a7c12...",
  "state": "running",
  "exit_code": null,
  "uptime_ms": 45000
}
```

### POST /machines/{id}/stop

Stop a running instance.

Returns 200 on success. Returns 404 if instance not found. Returns 409 if instance is already in a terminal state.

### POST /machines/{id}/snapshot

Take a snapshot of a running or stopped instance.

```json
{
  "snapshot_id": "snap-001",
  "digest": "blake3:deadbeef...",
  "size": 512000000
}
```

### DELETE /machines/{id}

Remove an instance and its local state. Does not remove artifacts from the content-addressed store.

### GET /events

Stream lifecycle events.

```json
[
  {
    "instance_id": "wm-0001",
    "machine_id": "blake3:9f3a7c12...",
    "kind": "admission-completed",
    "detail": "admitted",
    "timestamp": "2026-04-25T00:00:01Z",
    "sequence": 1
  },
  {
    "instance_id": "wm-0001",
    "machine_id": "blake3:9f3a7c12...",
    "kind": "running",
    "detail": "pid 12345",
    "timestamp": "2026-04-25T00:00:02Z",
    "sequence": 5
  }
]
```

Filter by instance: `GET /events?instance=wm-0001`

## Admission Pipeline

Every POST /machines request traverses:

```
validate request schema
  → resolve machine image
  → check trust policy
  → check resource limits (CPU, memory, disk)
  → check egress policy
  → check duration limit
  → check capacity availability
  → allocate resources
  → build start plan
  → return admission outcome
```

Possible outcomes:

| Status | Meaning |
|--------|---------|
| `admitted` | Request accepted, instance will be created |
| `denied` | Request rejected with typed reasons |
| `queued` | Request valid but capacity unavailable |

## Instance States

```
admitted → materializing → starting → running → stopping → stopped
                                        ↓
                                      failed
```

Terminal states: `stopped`, `failed`, `denied`.

## Authentication

All endpoints require authentication. The specific mechanism (API key, mTLS, OAuth) is host-adapter-specific and not defined by the portable control plane.

## Stability

Request and response schemas are versioned with the host service. The admission decision structure matches the deployment plan schema from D1.
