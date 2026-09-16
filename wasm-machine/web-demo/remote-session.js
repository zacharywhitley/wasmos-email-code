/**
 * Remote session backend — talks to controld/execd via HTTP.
 *
 * When the backend is "remote", sessions are managed by controld
 * (admission, scheduling) and execd (cell lifecycle, I/O).
 *
 * The browser is a peer, not a client — it speaks the same protocol
 * as any other daemon.
 */

// ---- Remote session API ----

/**
 * Create and start a remote machine via controld.
 * @param {string} controldUrl - e.g., "http://localhost:9090"
 * @param {Object} spec - MachineSpec JSON
 * @returns {Promise<{instanceId, machineId, cellId, execdUrl}>}
 */
export async function startRemoteMachine(controldUrl, spec) {
  // Step 1: Admit and schedule via controld
  const resp = await fetch(`${controldUrl}/v1/machines/schedule`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ spec, restore_from: null }),
  })

  if (!resp.ok) {
    const err = await resp.json().catch(() => ({}))
    throw new Error(`controld: ${err.error || resp.statusText}`)
  }

  const result = await resp.json()
  return {
    machineId: result.machine_id,
    cellId: result.cell?.started?.cell_id || result.cell?.prepared?.cell_id,
    hostId: result.host_id,
    status: result.status,
  }
}

/**
 * Stop a remote cell.
 * @param {string} execdUrl - e.g., "http://localhost:9091"
 * @param {string} cellId
 */
export async function stopRemoteCell(execdUrl, cellId) {
  const resp = await fetch(`${execdUrl}/v1/cells/${cellId}/stop`, {
    method: 'POST',
  })
  return resp.json()
}

/**
 * List cells on an execd host.
 * @param {string} execdUrl
 */
export async function listRemoteCells(execdUrl) {
  const resp = await fetch(`${execdUrl}/v1/cells`)
  return resp.json()
}

/**
 * Get cell info.
 * @param {string} execdUrl
 * @param {string} cellId
 */
export async function getRemoteCell(execdUrl, cellId) {
  const resp = await fetch(`${execdUrl}/v1/cells/${cellId}`)
  return resp.json()
}

/**
 * Get execd host capacity.
 * @param {string} execdUrl
 */
export async function getCapacity(execdUrl) {
  const resp = await fetch(`${execdUrl}/v1/capacity`)
  return resp.json()
}

/**
 * Get controld health.
 * @param {string} controldUrl
 */
export async function getHealth(controldUrl) {
  const resp = await fetch(`${controldUrl}/health`)
  return resp.json()
}

/**
 * List execution hosts known to controld.
 * @param {string} controldUrl
 */
export async function listHosts(controldUrl) {
  const resp = await fetch(`${controldUrl}/v1/hosts`)
  return resp.json()
}

// ---- Poll-based output stream ----

/**
 * Poll a remote cell for output.
 * In the future this should use Server-Sent Events or WebSocket.
 * For now, poll the cell logs endpoint.
 *
 * @param {string} execdUrl
 * @param {string} cellId
 * @param {Function} onOutput - (text: string) => void
 * @param {AbortSignal} signal - stop polling
 */
export async function pollCellOutput(execdUrl, cellId, onOutput, signal) {
  while (!signal.aborted) {
    try {
      const resp = await fetch(`${execdUrl}/v1/cells/${cellId}`)
      if (resp.ok) {
        const cell = await resp.json()
        if (cell.state === 'stopped' || cell.state === 'failed') {
          onOutput(`\r\n[cell ${cell.state}]\r\n`)
          break
        }
      }
    } catch (e) {
      // Network error — retry
    }
    await new Promise(r => setTimeout(r, 1000))
  }
}

/**
 * Build a minimal MachineSpec for the remote backend.
 * @param {string} name
 * @param {Object} opts
 */
export function buildMachineSpec(name, opts = {}) {
  return {
    schema_version: '1.0',
    name,
    machine_id: '',
    capability_profile: {
      trust_mode: 'strict',
      filesystem: true,
      network: opts.network || false,
      compute: false,
      repository: false,
      memory_bytes: (opts.memoryMiB || 64) * 1024 * 1024,
      cpus: 1,
    },
    kernel_ref: {
      digest: 'blake3:auto',
      size: 0,
      media_type: 'application/x-bzimage',
      sources: [],
    },
    rootfs_ref: null,
    disk_refs: [],
    snapshot_refs: [],
    tool_refs: [],
    restore_policy: null,
    vtpm_binding: null,
    network_attachments: [],
    network_policy: null,
    policy_ref: null,
    deployment_hints: [
      { key: 'preferred_target', value: 'browser' },
    ],
  }
}
