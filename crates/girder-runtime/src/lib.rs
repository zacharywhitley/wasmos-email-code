//! Girder runtime (DESIGN.md §16): scheduler, the hybrid actor loop, the
//! two-lane mailbox, supervision, capability manager, transport.
//!
//! Phase 0 scaffold. Modules map 1:1 to milestones in IMPLEMENTATION.md.

#![forbid(unsafe_code)]

/// `ActorName` → current `IncarnationId` → handle, with stale-ref detection
/// (§5.2–5.3). Lands in M0.
pub mod registry {
    // TODO(M0): ActorRegistry + monitors (§5.3).
}

/// Two-lane bounded mailbox: non-blocking request lane (`MailboxFull`) +
/// reserved reply lane (§6.1, §6.5). Lands in M0.
pub mod mailbox {
    // TODO(M0): two-lane bounded mailbox.
}

/// The unified per-actor host loop (one task per actor); turn-based default +
/// opt-in loop; component + core-module SIR flavors share it (§5.4). M0
/// (turn/component) → M2 (loop) → M3 (SIR flavor).
pub mod actor_loop {
    // TODO(M0): turn-based component actor loop.
}

/// Placement + multicore scheduling; epoch-driven preemption (§7). M1
/// (parallel placement) → M2 (epoch preemption / reduction model, §7.4).
pub mod scheduler {
    // TODO(M1): multicore placement. TODO(M2): epoch preemption.
}

/// Minimal `ONE_FOR_ONE` supervision; restart = re-instantiate from the
/// persisted `SpawnSpec` as a new incarnation (§8). Lands in M2.
pub mod supervisor {
    // TODO(M2): minimal supervisor + failure taxonomy wiring (§8.4–8.5).
}

/// Capability manager. `Unmanaged` = no code here (the MVP critical path,
/// §9.1). `Managed` (enforcement → delegation/revocation) is M4.
pub mod capabilities {
    // TODO(M4): Managed-mode manager (§9). Unmanaged needs nothing.
}

/// Single-node in-process routing; lane selection; (Managed) cap-handle
/// translation (§12). M0 (local routing).
pub mod transport {
    // TODO(M0): in-process routing.
}
