/**
 * Source-fencing state machine for the WasmOS continuity substrate.
 *
 * TypeScript port of the Rust `FenceGuard` in
 * `wasm-continuity/crates/wasm-continuity-fencing/src/lib.rs`. Same
 * state machine, same invariants — enforces §8's "never two
 * simultaneously authoritative instances after migration" by
 * tracking a per-workload fence state (`Active → Quiescing → Fenced`)
 * that the guest consults via `verifyActive` before every mutation.
 *
 * ## Concurrency model
 *
 * The Rust guard wraps its state in `Arc<Mutex<...>>` because Rust
 * substrates run on multi-threaded runtimes. JavaScript is
 * single-threaded per event loop, so no mutex is needed — the class
 * is a plain object mutated in place. Multiple holders across
 * modules share the same instance by passing the same reference
 * around; there is no `Clone` operation because JS references are
 * already shareable.
 *
 * If a future host lifts wasmos into a Worker + main-thread split
 * where both threads drive the same fence (unlikely — the fence
 * lives on the wasm side), a SharedArrayBuffer-backed variant would
 * land here as a sibling class.
 *
 * ## When the substrate emits `SourceFenced`
 *
 * When [`commitFence`](FenceGuard.commitFence) returns without
 * throwing, the substrate driving this guard is responsible for
 * emitting the `SourceFenced` audit event via
 * `SubstrateProtocol.emitAuditEvent`. This module deliberately does
 * not depend on the audit sink and does not emit audit traffic
 * itself — matches the Rust crate's separation of concerns.
 */

import type { Generation, WorkloadId } from './continuity-types.js'

// -----------------------------------------------------------------------------
// State
// -----------------------------------------------------------------------------

/**
 * The three states a workload's local authority can be in.
 *
 * `Active` is the normal running state. `Quiescing` means the
 * substrate has requested a freeze — no new mutations are allowed,
 * but the freeze itself may still be aborted (transport failure,
 * destination rejection), in which case the guard returns to
 * `Active`. `Fenced` is terminal: the destination has activated,
 * this instance has released authority, and every subsequent
 * mutation-check must fail.
 */
export type FenceState =
  | { readonly tag: 'active'; readonly generation: Generation }
  | { readonly tag: 'quiescing'; readonly sinceGeneration: Generation }
  | { readonly tag: 'fenced'; readonly atGeneration: Generation }

// -----------------------------------------------------------------------------
// Errors
// -----------------------------------------------------------------------------

/**
 * Reasons a fence operation refused a caller. Mirrors Rust's
 * `FenceError` variant-for-variant. Represented as a class so
 * `instanceof` narrowing works alongside the discriminant.
 */
export class FenceError extends Error {
  public readonly info:
    | { readonly kind: 'quiescing'; readonly sinceGeneration: Generation }
    | { readonly kind: 'fenced'; readonly atGeneration: Generation }
    | {
        readonly kind: 'invalid-transition'
        readonly from: FenceState
        readonly to: 'quiesce' | 'resume' | 'commit-fence'
      }

  constructor(
    info:
      | { kind: 'quiescing'; sinceGeneration: Generation }
      | { kind: 'fenced'; atGeneration: Generation }
      | {
          kind: 'invalid-transition'
          from: FenceState
          to: 'quiesce' | 'resume' | 'commit-fence'
        },
  ) {
    super(FenceError.message(info))
    this.name = 'FenceError'
    this.info = info
  }

  private static message(info: FenceError['info']): string {
    switch (info.kind) {
      case 'quiescing':
        return `workload is quiescing at generation ${info.sinceGeneration.value}; no mutations permitted`
      case 'fenced':
        return `workload was fenced at generation ${info.atGeneration.value}; authority has been released`
      case 'invalid-transition':
        return `invalid transition from ${info.from.tag} to ${info.to}`
    }
  }
}

// -----------------------------------------------------------------------------
// Guard
// -----------------------------------------------------------------------------

/**
 * Shared fence guard. Multiple holders across the substrate and the
 * guest share the same instance by holding the same reference — JS
 * has no `Clone` because references are already shareable, in
 * contrast to Rust's `Arc<Mutex<...>>` wrapper.
 *
 * State transitions:
 *
 * ```text
 *   Active(gen) --quiesce()--> Quiescing(gen)
 *   Quiescing(gen) --resume()--> Active(gen)
 *   Quiescing(gen) --commit_fence()--> Fenced(gen)
 *   Fenced(gen) is terminal.
 * ```
 *
 * `verifyActive()` returns the current active generation, or throws
 * a [`FenceError`] describing why the mutation must not proceed.
 * All other transitions throw [`FenceError`] with a
 * `invalid-transition` payload when called from the wrong state.
 */
export class FenceGuard {
  private state: FenceState
  private readonly _workloadId: WorkloadId

  /**
   * Construct a fresh guard in the [`active`] state at `generation`.
   */
  constructor(workloadId: WorkloadId, generation: Generation) {
    this._workloadId = workloadId
    this.state = { tag: 'active', generation }
  }

  /** The workload this guard belongs to. Stable across every transition. */
  workloadId(): WorkloadId {
    return this._workloadId
  }

  /** Current state. Cheap snapshot — the returned value is not live-updated. */
  currentState(): FenceState {
    return this.state
  }

  /**
   * `Active → Quiescing`. Called by the substrate at the start of
   * freeze. Any other starting state throws an `invalid-transition`
   * [`FenceError`].
   */
  quiesce(): void {
    if (this.state.tag !== 'active') {
      throw new FenceError({
        kind: 'invalid-transition',
        from: this.state,
        to: 'quiesce',
      })
    }
    this.state = { tag: 'quiescing', sinceGeneration: this.state.generation }
  }

  /**
   * `Quiescing → Active`. Called by the substrate when a handoff
   * aborts before commit (transport failure, destination rejection).
   * Any other starting state throws an `invalid-transition`
   * [`FenceError`].
   */
  resume(): void {
    if (this.state.tag !== 'quiescing') {
      throw new FenceError({
        kind: 'invalid-transition',
        from: this.state,
        to: 'resume',
      })
    }
    this.state = { tag: 'active', generation: this.state.sinceGeneration }
  }

  /**
   * `Quiescing → Fenced`. Called by the substrate on receipt of the
   * destination's activation ack. The generation carried in `Fenced`
   * is the CURRENT generation (the one the source held) — the
   * destination's activated generation is `source + 1` and lives on
   * the destination's own guard, not this one. Any other starting
   * state throws an `invalid-transition` [`FenceError`].
   *
   * On success the caller (SubstrateProtocol) is responsible for
   * emitting the `SourceFenced` audit event; this class deliberately
   * has no coupling to the audit sink.
   */
  commitFence(): void {
    if (this.state.tag !== 'quiescing') {
      throw new FenceError({
        kind: 'invalid-transition',
        from: this.state,
        to: 'commit-fence',
      })
    }
    this.state = { tag: 'fenced', atGeneration: this.state.sinceGeneration }
  }

  /**
   * Called by the workload before every mutation. Returns the
   * current active generation on success, or throws a [`FenceError`]
   * describing why the mutation must not proceed.
   *
   * Never returns `invalid-transition` — that variant is reserved
   * for transition attempts, not query attempts.
   */
  verifyActive(): Generation {
    switch (this.state.tag) {
      case 'active':
        return this.state.generation
      case 'quiescing':
        throw new FenceError({
          kind: 'quiescing',
          sinceGeneration: this.state.sinceGeneration,
        })
      case 'fenced':
        throw new FenceError({
          kind: 'fenced',
          atGeneration: this.state.atGeneration,
        })
    }
  }
}
