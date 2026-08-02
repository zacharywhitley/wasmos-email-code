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
// 2. Fingertip targets from `myPos`: for i in 0..RING_BITS-1:
//    `finger[i] = (myPos + 2^i) mod 2^63`.
//    The classic Chord paper defines finger[i] over the ID-space
//    bit width `m` (here 63), NOT over `log2(N)`. With SHA256-
//    hashed positions the average gap between adjacent peers on
//    the ring is `2^63 / N` — at N=100 that's ~9.2·10^16, orders
//    of magnitude larger than the small-i finger offsets. Iterating
//    only i∈[0, ceil(log2(N))) (as M35 fixed) produced fingers
//    that all fell inside the same inter-peer gap, so every one
//    resolved to the immediate successor — the effective topology
//    was a plain successor/predecessor RING of degree 2, not a
//    fingertip mesh. See docs/milestone-35-chord-fragmentation.md.
//
//    We deduplicate via a Set, so the actual out-set converges to
//    O(log2 N) unique successors (the paper's classic guarantee)
//    even though we probe RING_BITS fingertip positions.
//
// 3. Neighbor selection: for each fingertip position, find the
//    peer whose position is the immediate successor on the ring
//    (i.e., the smallest position ≥ finger[i], wrapping around).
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
// * Measured post-M35 with the RING_BITS-wide finger loop (offline
//   simulation over deterministic peer IDs p1..pN, token fixed):
//     N=3   deg 2      diameter 1      (full-mesh fallback, N<minN)
//     N=5   deg 3-4    diameter 2
//     N=10  deg 4-9    diameter 2
//     N=20  deg 4-17   diameter 2
//     N=40  deg 5-23   diameter 3
//     N=60  deg 6-26   diameter 3
//     N=80  deg 6-32   diameter 3
//     N=100 deg 8-38   diameter 3
//     N=120 deg 7-42   diameter 4
//     N=200 deg 7-41   diameter 4
//   Diameter stays O(log N) as expected. Degree grows more slowly
//   than the log2(N)-per-side textbook because the SHA256 hash
//   distribution produces variable inter-peer arcs, so some peers
//   land on rare high-degree "hub" positions while others cluster
//   in low-degree regions — still fully connected, still O(log N)
//   diameter, well below full-mesh's linear DC-per-peer growth.
//
// * At N=3: full-mesh (2 DCs per peer) is smaller than Chord's
//   fingertip set (~2 DCs), so the module returns FULL for N ≤ 4.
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

// Compute log2(N) rounded up. Historical helper: pre-M35 the
// fingertip loop bounded on this to produce ceil(log2(N)) probes.
// That was wrong — with hashed positions spread across [0, 2^63),
// the small-i offsets 2^0..2^{log2(N)-1} all sit inside the average
// inter-peer gap of ~2^63/N, so every finger resolved to the
// immediate successor and the graph collapsed to a plain ring
// (degree 2, diameter N/2). Kept for other callers / tests; the
// active finger loop now iterates over RING_BITS. See the module
// header + M35 doc for the walk-through.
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

    // Compute my outgoing fingertips: for each i in [0, RING_BITS),
    // find the successor of (myPos + 2^i) mod RING_SIZE.
    //
    // M35-chord-fragmentation: pre-M35 this loop iterated `i` from 0
    // to `ceilLog2(N)-1` (~7 iterations at N=100). With SHA256-hashed
    // positions distributed uniformly across [0, 2^63), the average
    // inter-peer gap is ~2^63/N ≈ 9.2·10^16 at N=100. The finger
    // offsets 2^0..2^6 (max 64) are dwarfed by that gap, so every
    // finger resolved to the immediate successor and the resulting
    // topology was a plain ring of degree 2. The Set dedup below
    // hid this — a well-formed Chord fingertip mesh and a plain ring
    // both produce a set of "unique successors", they just have very
    // different SIZES. At N≤80 every ring edge is reliable enough
    // that pair setup succeeds ~100% of the time; at N=100 the
    // long boot-burst tail (dt 34-83s) makes 2+ ring-edge failures
    // likely, and a 2-edge failure partitions a ring into two arcs
    // — the exact 33+67 fragmentation observed. Iterating over
    // RING_BITS spreads fingertips across the full ring, restoring
    // Chord's O(log N) diameter and multi-path redundancy so a
    // single stalled pair can't sever the graph. See
    // docs/milestone-35-chord-fragmentation.md.
    const RING_BITS_N = Number(RING_BITS);
    const outgoing = new Set();
    for (let i = 0; i < RING_BITS_N; i++) {
        const target = (myPos + (1n << BigInt(i))) % RING_SIZE;
        const successor = findSuccessor(target, sorted);
        if (successor !== selfPeerId) outgoing.add(successor);
    }

    // Compute bidirectional set: peers whose outgoing set includes me.
    // We compute each peer's outgoing on the fly rather than caching
    // (N is small enough that O(N · RING_BITS) is still fine — at
    // N=100 that's ~6300 findSuccessor calls per peer, sub-100ms).
    // Must use the SAME finger-count bound as the outgoing loop so
    // the graph stays symmetric — if we probed fewer fingers here
    // than in `outgoing`, some outgoing edges wouldn't be mirrored
    // as inbound on the other side, and the two peers' `chordSet`s
    // would disagree about whether the pair should exist.
    const bidirectional = new Set(outgoing);
    for (const otherId of allPeerIds) {
        if (otherId === selfPeerId) continue;
        const otherPos = positions.get(otherId);
        for (let i = 0; i < RING_BITS_N; i++) {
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
