//! ADR-0013 follow-on — the boot-time swap that replaces the
//! internal-error `BootDispatcher` stub with a real
//! `SqlServiceDispatcher` after `build_service_graph` finishes.
//!
//! This proves the swap actually takes effect: without it, a
//! scheduler firing would fall back to the stub and the recorded
//! firing summary would be `err:internal`. After the swap, the
//! firing routes through the SqlService's dispatch surface — a
//! job with an unregistered target (`test.echo`) records
//! `err:not-found`, which is distinguishable from the stub's
//! `err:internal` and is the strongest single signal that the
//! real dispatcher is in the driver's slot.
//!
//! The scheduler engine + provider surface itself is exercised in
//! `crates/wasmos-scheduler/tests/scheduler_sql.rs`; this file
//! covers ONLY the bootstrap-side wiring.

use std::time::{Duration, Instant};

use uuid::Uuid;
use wasmos_runtime::bootstrap::init;
use wasmos_scheduler::{Job, Trigger};

/// Deadline for the async firing pipeline to land the firing record.
/// The driver spawns dispatch on a separate tokio task; poll on the
/// firing store to observe it. 2s is generous — the actual latency
/// on a warm machine is sub-millisecond.
const FIRING_DEADLINE: Duration = Duration::from_secs(2);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn trigger_now_reaches_the_real_dispatcher_after_boot_swap() {
    let system = init().await.expect("init");

    // Persist a job whose target is not registered as a procedure.
    // Cron trigger suppresses the timer-driven fire path — the
    // firing we observe MUST be the one from `trigger_now`, so the
    // test controls when it lands.
    let job_id = Uuid::now_v7();
    let job = Job::new(
        job_id,
        "boot-swap-smoke".into(),
        "test.echo".into(),
        "[]".into(),
        Trigger::Cron("* * * * *".into()),
        0,
    );
    system
        .scheduler()
        .store()
        .put_job(job)
        .expect("put_job succeeds");

    // Fire directly through the engine handle to avoid the CALL
    // parser's arg-splitting brittleness (Slice-11 splits on `,`
    // which trips on JSON payloads). If the swap didn't take,
    // `trigger_now` would still return Ok(workflow-id) because the
    // driver replies BEFORE the dispatched CALL completes — so the
    // trigger_now return value alone isn't enough. The firing
    // summary is where the swap becomes observable.
    let workflow_id = system
        .scheduler()
        .trigger_now(job_id)
        .expect("trigger_now must return Ok — driver was spawned at boot");
    assert!(
        workflow_id.starts_with("sched:"),
        "workflow id shape from ADR-0013: {workflow_id}"
    );

    // Poll the store for the firing record. The dispatched CALL
    // runs on a task the driver spawned off-thread; we cannot join
    // it deterministically, so we poll.
    let firing = wait_for_firing(&system, job_id).await;
    assert_eq!(
        firing.workflow_id, workflow_id,
        "firing must be for the workflow-id we just triggered"
    );

    // The distinguishing assertion — proves the real dispatcher is
    // in the slot rather than the BootDispatcher stub:
    //
    // - BootDispatcher returns `ProcedureError::Internal("bootstrap
    //   scheduler dispatcher stub: ... unreachable ...")` → summary
    //   `err:internal`.
    // - SqlServiceDispatcher walks the SqlService's provider
    //   registry for `test.echo`, finds no such schema/procedure,
    //   returns `ProcedureError::NotFound` → summary
    //   `err:not-found`.
    assert_eq!(
        firing.result_summary, "err:not-found",
        "firing summary must record the real dispatcher's NotFound \
         (would be 'err:internal' if the BootDispatcher stub were \
         still in the driver's slot). Got: {}",
        firing.result_summary
    );
}

async fn wait_for_firing(
    system: &wasmos_runtime::bootstrap::System,
    job_id: Uuid,
) -> wasmos_scheduler::Firing {
    let deadline = Instant::now() + FIRING_DEADLINE;
    loop {
        let firings = system
            .scheduler()
            .store()
            .list_firings(job_id)
            .expect("list_firings");
        if let Some(f) = firings.into_iter().next() {
            return f;
        }
        assert!(
            Instant::now() < deadline,
            "firing did not land within {FIRING_DEADLINE:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
