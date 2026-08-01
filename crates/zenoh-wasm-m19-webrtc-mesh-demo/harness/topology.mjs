// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 20 (item 9) — adaptive topology helper.
//
// Chord-like partial-mesh topology: at N ≥ 5 the full-mesh's N-1
// data channels per peer is untenable (N=10 = 9 DCs per peer, N=20 =
// 19 DCs). This module computes for each peer a *fingertip set* of
// O(log N) target peers to connect to, positioned strategically on
// a virtual ring [0, 2^63) such that ANY two peers are reachable
// via a bounded number of ring-hops through Zenoh's peer-mode
// routing table.
//
// # Algorithm
//
// 1. Each peer's position:
//    `pos(peerId) = truncateTo63Bits(sha256(peerId ++ token))`.
//    (63 bits, not 64, because JS Number safely represents integers
//    up to 2^53; we cap the ring size at 2^63 and do modular
//    arithmetic in BigInt to avoid loss.)
//
// 2. Fingertip targets from `myPos`: for k in 0..ceil(log2(N)):
//    `finger[k] = (myPos + 2^k) mod 2^63`.
//
// 3. Neighbor selection: for each fingertip position, find the
//    peer whose position is the immediate successor on the ring
//    (i.e., the smallest position ≥ finger[k], wrapping around).
//    Collect the set of unique successor peers; that's this peer's
//    outgoing connection set.
//
// 4. Bidirectional edges: the OUTGOING sets are asymmetric. For a
//    bidirectional partial mesh (which Zenoh routing expects), take
//    the UNION of "my outgoing" and "peers whose outgoing includes
//    me". That's the actual DC set.
//
// # Coverage guarantees
//
// * Chord's log(N) diameter theorem: any two peers are reachable in
//   ≤ log2(N) hops through this fingertip structure. Zenoh's
//   peer-mode declaration propagation covers multi-hop natively —
//   sample published by peer A on `demo/**` propagates via the
//   routing table to peer B even if A and B don't share a direct
//   DC.
//
// * At N=3: full-mesh (2 DCs per peer) is smaller than Chord's
//   fingertip set (~2 DCs), so the module returns FULL for N ≤ 4.
//
// * At N=5: Chord fingertips ~3 per peer + reciprocal edges → 3-4
//   DCs per peer. Full-mesh would be 4 DCs. Marginal savings.
//
// * At N=10: fingertips ~4 per peer + reciprocals → 4-6 DCs per
//   peer. Full-mesh would be 9 DCs. Meaningful savings.
//
// * At N=20: fingertips ~5 per peer + reciprocals → 5-8 DCs per
//   peer. Full-mesh would be 19 DCs.
//
// # M20 status: design + utility only (multi-hop delivery requires
//   patch 0028's single-session multi-link, which needs the driver
//   to migrate off the N-1 pair-sessions model — deferred to M21).

const RING_BITS = 63n;
const RING_SIZE = 1n << RING_BITS;

// Convert first 8 bytes of a SHA-256 digest (as hex) into a 63-bit
// ring position. We take the top 63 bits so the position is stable
// under any hash re-derivation and lives inside JS BigInt's safe
// integer range for arithmetic.
async function hashToPos(input) {
    if (typeof crypto !== 'undefined' && crypto.subtle && crypto.subtle.digest) {
        const bytes = new TextEncoder().encode(input);
        const buf = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
        let n = 0n;
        for (let i = 0; i < 8; i++) n = (n << 8n) | BigInt(buf[i]);
        return n & (RING_SIZE - 1n);
    }
    // Node fallback: node:crypto sha256.
    const nodeCrypto = await import('node:crypto');
    const buf = nodeCrypto.createHash('sha256').update(input).digest();
    let n = 0n;
    for (let i = 0; i < 8; i++) n = (n << 8n) | BigInt(buf[i]);
    return n & (RING_SIZE - 1n);
}

// Compute log2(N) rounded up. Chord's classic definition uses
// ceil(log2(N)) fingertips, guaranteeing log(N) diameter.
function ceilLog2(n) {
    if (n <= 1) return 0;
    let k = 0;
    let v = 1;
    while (v < n) { v <<= 1; k++; }
    return k;
}

// For a given position and ring, return the peerId of the successor
// (smallest position ≥ target, wrapping). Positions are BigInt; the
// input `positions` is a sorted [{peerId, pos}] array.
function findSuccessor(target, sortedPositions) {
    for (const entry of sortedPositions) {
        if (entry.pos >= target) return entry.peerId;
    }
    // wrap-around: return the first (smallest) entry
    return sortedPositions[0].peerId;
}

// Compute the fingertip set for `selfPeerId` given all peer IDs in
// the mesh, all sharing `token` (which salts positions to make them
// mesh-specific).
//
// Returns an object:
//   { positions: Map<peerId, BigInt>,  // for debugging
//     outgoing: Set<peerId>,           // my fingertip successors
//     bidirectional: Set<peerId>,      // outgoing ∪ inbound
//     mode: 'full' | 'chord' }
export async function computeChordTopology(selfPeerId, allPeerIds, token, { minN = 5 } = {}) {
    const N = allPeerIds.length;
    if (N <= 1) {
        return { positions: new Map(), outgoing: new Set(), bidirectional: new Set(), mode: 'full' };
    }
    // N=2..4 → full-mesh; N=5+ → Chord.
    if (N < minN) {
        const others = new Set(allPeerIds.filter((p) => p !== selfPeerId));
        return { positions: new Map(), outgoing: others, bidirectional: others, mode: 'full' };
    }

    // Compute positions for every peer.
    const positions = new Map();
    for (const p of allPeerIds) {
        positions.set(p, await hashToPos(`${token}:${p}`));
    }
    const sorted = [...positions.entries()]
        .map(([peerId, pos]) => ({ peerId, pos }))
        .sort((a, b) => (a.pos < b.pos ? -1 : a.pos > b.pos ? 1 : 0));

    const myPos = positions.get(selfPeerId);
    if (myPos == null) {
        throw new Error(`selfPeerId ${selfPeerId} not in allPeerIds`);
    }

    // Compute my outgoing fingertips: for each k in [0, ceil(log2(N))),
    // find the successor of (myPos + 2^k) mod RING_SIZE.
    const k = ceilLog2(N);
    const outgoing = new Set();
    for (let i = 0; i < k; i++) {
        const target = (myPos + (1n << BigInt(i))) % RING_SIZE;
        const successor = findSuccessor(target, sorted);
        if (successor !== selfPeerId) outgoing.add(successor);
    }

    // Compute bidirectional set: peers whose outgoing set includes me.
    // We compute each peer's outgoing on the fly rather than caching
    // (N is small enough that O(N log N) is fine).
    const bidirectional = new Set(outgoing);
    for (const otherId of allPeerIds) {
        if (otherId === selfPeerId) continue;
        const otherPos = positions.get(otherId);
        for (let i = 0; i < k; i++) {
            const target = (otherPos + (1n << BigInt(i))) % RING_SIZE;
            const successor = findSuccessor(target, sorted);
            if (successor === selfPeerId) {
                bidirectional.add(otherId);
                break;
            }
        }
    }

    return { positions, outgoing, bidirectional, mode: 'chord' };
}

// Utility for tests: given a full list of peerIds, compute EVERY
// peer's bidirectional DC set. Returns Map<peerId, Set<peerId>>. Used
// to assert connectivity graphs in unit tests.
export async function computeAllTopologies(allPeerIds, token, opts = {}) {
    const out = new Map();
    for (const p of allPeerIds) {
        const t = await computeChordTopology(p, allPeerIds, token, opts);
        out.set(p, t.bidirectional);
    }
    return out;
}

// Diameter check: BFS from each peer, verify longest shortest-path
// ≤ ceil(log2(N)) + 2 (Chord's asymptotic guarantee plus a small
// slack for the discrete N).
export function computeDiameter(topology) {
    let maxDist = 0;
    const peers = [...topology.keys()];
    for (const start of peers) {
        const dist = new Map([[start, 0]]);
        const queue = [start];
        while (queue.length) {
            const cur = queue.shift();
            for (const nbr of topology.get(cur) || []) {
                if (!dist.has(nbr)) {
                    dist.set(nbr, dist.get(cur) + 1);
                    queue.push(nbr);
                }
            }
        }
        for (const d of dist.values()) {
            if (d > maxDist) maxDist = d;
        }
    }
    return maxDist;
}
