//! ADR-0014 §S1.d — end-to-end proof the workflow substrate is
//! wired into the runtime bootstrap and both surfaces (CALL +
//! SELECT) return the expected zero rows against a bare install.
//!
//! §S1 acceptance criterion:
//!   "Registration path proven end-to-end via
//!    `CALL wasmos.workflow.list()` returning zero rows against the
//!    no-op provider."
//!
//! This test drives that + the sibling SELECT path:
//!   `SELECT * FROM "wasmos.workflows.workflows"` also returns zero
//!   rows, because the projection provider walks the same substrate.

use base64::Engine as _;
use wasmos_runtime::bootstrap::init;
use wasmos_runtime::projections::Value;

/// Base64-encoded minimum-viable component fixture — the same
/// `wat::parse_str("(component)")` bytes the CM's own tests use.
/// Encoded fresh per call so the byte-shape stays visible at the
/// call site rather than baked into a static string constant.
fn tiny_component_b64() -> String {
    let bytes = wat::parse_str("(component)").expect("wat parses");
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[tokio::test(flavor = "multi_thread")]
async fn bare_bootstrap_call_wasmos_workflow_list_returns_zero_rows() {
    let system = init().await.expect("init must succeed");
    // `CALL wasmos.workflow.list()` — no args. Bare install has just
    // the null provider registered, which returns an empty
    // list_ids() → substrate returns zero rows.
    let out = system
        .sql()
        .execute("CALL wasmos.workflow.list()")
        .expect("wasmos.workflow.list CALL must dispatch cleanly");
    assert!(
        out.rows.is_empty(),
        "bare install must return zero rows from wasmos.workflow.list(); got {} rows",
        out.rows.len()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn bare_bootstrap_select_from_workflows_projection_returns_zero_rows() {
    let system = init().await.expect("init must succeed");
    let out = system
        .sql()
        .execute("SELECT * FROM \"wasmos.workflows.workflows\"")
        .expect(
            "SELECT * FROM wasmos.workflows.workflows must resolve — projection registered at boot",
        );
    assert!(
        out.rows.is_empty(),
        "bare install must return zero rows from the workflows projection; got {} rows",
        out.rows.len()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn wasmos_workflow_status_on_unknown_prefix_surfaces_invalid_argument() {
    // `CALL wasmos.workflow.status('unknown:xyz')` — no provider
    // registered under 'unknown', so the substrate surfaces an
    // InvalidArgument the SqlService propagates as a query error.
    let system = init().await.expect("init");
    let err = system
        .sql()
        .execute("CALL wasmos.workflow.status('unknown:xyz')")
        .expect_err("unknown prefix must surface as an error");
    let msg = format!("{err:?}");
    // Substrate's error naming the prefix survives translation
    // through the SqlService procedure-error path.
    assert!(
        msg.contains("unknown"),
        "error must name the missing prefix; got: {msg}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn wasmos_workflow_status_on_null_prefix_surfaces_not_found() {
    // 'null:tail' resolves to the null provider registered at boot;
    // that provider returns NotFound, which surfaces as a
    // ProcedureError::NotFound the SqlService turns into a
    // "procedure returned an error" query result.
    let system = init().await.expect("init");
    let err = system
        .sql()
        .execute("CALL wasmos.workflow.status('null:any')")
        .expect_err("null provider returns NotFound → query error");
    let msg = format!("{err:?}");
    assert!(
        msg.contains("NotFound") || msg.contains("not found"),
        "error must surface as NotFound-shaped; got: {msg}"
    );
}

// ---- ADR-0014 §S2 — scheduler-side wire-through ----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scheduler_firing_surfaces_through_wasmos_workflow_status() {
    // Full ADR-0014 §S2 loop:
    //   1. Persist a job directly through the scheduler store.
    //   2. `trigger_now(job_id)` returns a `sched:<uuid>` workflow-id
    //      and dispatches synchronously (or via the driver task).
    //   3. Poll `list_firings` until the firing lands.
    //   4. `CALL wasmos.workflow.status('sched:<uuid>')` MUST return
    //      one row describing the completed firing.
    //   5. `CALL wasmos.workflow.describe('sched:<uuid>')` MUST return
    //      two step rows (started + terminal).
    //   6. `SELECT * FROM "wasmos.workflows.workflows"` MUST now
    //      surface the firing as one row.
    use std::time::{Duration, Instant};
    use uuid::Uuid;
    use wasmos_scheduler::{Job, Trigger};

    let system = init().await.expect("init");
    // Cron trigger suppresses the timer-driven fire path — the
    // firing we observe MUST be the one from `trigger_now`. Target
    // resolves to no registered procedure so the dispatcher records
    // `err:not-found` — a Failed status in the substrate view.
    let job_id = Uuid::now_v7();
    let job = Job::new(
        job_id,
        "workflow-substrate-s2-smoke".into(),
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

    let workflow_id = system
        .scheduler()
        .trigger_now(job_id)
        .expect("trigger_now must return Ok");
    assert!(
        workflow_id.starts_with("sched:"),
        "workflow id shape: {workflow_id}"
    );

    // Poll for the firing to land — driver task runs off-thread.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let firings = system
            .scheduler()
            .store()
            .list_firings(job_id)
            .expect("list_firings");
        if firings.iter().any(|f| f.workflow_id == workflow_id) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "firing did not appear within 5s"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // §S2 substrate path — status returns one row with real fields.
    let call = format!("CALL wasmos.workflow.status('{workflow_id}')");
    let status_out = system
        .sql()
        .execute(&call)
        .expect("CALL wasmos.workflow.status must dispatch");
    assert_eq!(
        status_out.rows.len(),
        1,
        "status must return exactly one row for a known firing"
    );
    let Value::Json(row_json) = &status_out.rows[0][0] else {
        panic!("status row must be a Value::Json cell; got {:?}", status_out.rows[0][0]);
    };
    // Every recorded firing is terminal-by-construction; target
    // procedure doesn't exist → summary is `err:not-found` →
    // status classifies as `failed`. The origin is the job-id we
    // just created; the id is what trigger_now returned.
    assert!(
        row_json.contains(&format!("\"id\":\"{workflow_id}\"")),
        "status row must include the wire-form workflow-id; got: {row_json}"
    );
    assert!(
        row_json.contains("\"provider\":\"sched\""),
        "status row must name the sched provider; got: {row_json}"
    );
    assert!(
        row_json.contains("\"status\":\"failed\""),
        "target 'test.echo' is unregistered — dispatcher records err:not-found → status=failed; got: {row_json}"
    );

    // Describe returns two step rows (started + terminal).
    let call = format!("CALL wasmos.workflow.describe('{workflow_id}')");
    let describe_out = system
        .sql()
        .execute(&call)
        .expect("CALL wasmos.workflow.describe");
    assert_eq!(
        describe_out.rows.len(),
        2,
        "describe must return two step rows (started + terminal)"
    );

    // Direct check on the scheduler's store — confirms the firing
    // record is where we expect before we ask the projection to
    // walk for it.
    let store_firings = system
        .scheduler()
        .store()
        .list_firings(job_id)
        .expect("list_firings");
    assert!(
        store_firings.iter().any(|f| f.workflow_id == workflow_id),
        "store must hold the firing before projection scans; got {store_firings:?}"
    );

    // Projections are materialised at boot + on `CALL
    // wasmos.system.refresh()`. Boot ran before the firing, so we
    // need to trigger a refresh for the new firing to become visible
    // through the SELECT surface. This is the ADR-0014
    // §Progress-observation posture: SQL callers loop on
    // `wasmos.workflow.status(id)` (which dispatches live through
    // the substrate) between refreshes, and use the projection
    // for aggregate queries that tolerate a boot-refresh cadence.
    system
        .sql()
        .execute("CALL wasmos.system.refresh()")
        .expect("refresh must re-materialise projections");

    // Projection surfaces the firing. Uses COUNT(*) first to confirm
    // the relation resolves + rows are visible, then a projection
    // over the id column to assert our specific workflow-id lands.
    let count_out = system
        .sql()
        .execute("SELECT COUNT(*) FROM \"wasmos.workflows.workflows\"")
        .expect("COUNT(*) on workflows projection");
    let count = match &count_out.rows[0][0] {
        Value::S64(v) => *v,
        other => panic!("COUNT(*) must be S64; got {other:?}"),
    };
    assert!(
        count >= 1,
        "projection must surface at least one row after firing; got count={count}"
    );

    let projection_out = system
        .sql()
        .execute("SELECT id, provider, status FROM \"wasmos.workflows.workflows\"")
        .expect("SELECT projection must resolve");
    assert!(
        projection_out.rows.iter().any(|r| matches!(
            &r[0],
            Value::String(s) if s == &workflow_id
        )),
        "projection must surface the freshly-fired workflow; count={count} rows={:?}",
        projection_out.rows
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn wasmos_workflow_cancel_on_recorded_firing_surfaces_already_terminal() {
    // Firings are terminal by construction — cancel MUST report
    // AlreadyTerminal so operators see the honest state. Same setup
    // as above; assert on the cancel CALL rather than status.
    use std::time::{Duration, Instant};
    use uuid::Uuid;
    use wasmos_scheduler::{Job, Trigger};

    let system = init().await.expect("init");
    let job_id = Uuid::now_v7();
    let job = Job::new(
        job_id,
        "cancel-terminal-smoke".into(),
        "test.echo".into(),
        "[]".into(),
        Trigger::Cron("* * * * *".into()),
        0,
    );
    system
        .scheduler()
        .store()
        .put_job(job)
        .expect("put_job");
    let workflow_id = system
        .scheduler()
        .trigger_now(job_id)
        .expect("trigger_now");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let firings = system
            .scheduler()
            .store()
            .list_firings(job_id)
            .expect("list_firings");
        if firings.iter().any(|f| f.workflow_id == workflow_id) {
            break;
        }
        assert!(Instant::now() < deadline, "firing did not appear");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let call = format!("CALL wasmos.workflow.cancel('{workflow_id}', 'operator')");
    let err = system
        .sql()
        .execute(&call)
        .expect_err("cancel on terminal firing must surface an error");
    let msg = format!("{err:?}");
    assert!(
        msg.contains("terminal") || msg.contains("Terminal"),
        "error must name the already-terminal condition; got: {msg}"
    );
}

// ---- ADR-0014 §S3 — component-manager-side wire-through ----

#[tokio::test(flavor = "multi_thread")]
async fn cm_start_returns_cm_prefixed_workflow_id_and_records_completed() {
    // Full ADR-0014 §S3 loop:
    //   1. `CALL wasmos.components.start(...)` returns a workflow-id
    //      shaped `cm:<uuid>`.
    //   2. `CALL wasmos.workflow.status('cm:<uuid>')` returns the
    //      matching WorkflowDescriptor with status="completed",
    //      provider="cm", origin="wasmos.components.start".
    //   3. `CALL wasmos.workflow.describe('cm:<uuid>')` returns the
    //      three-step history (pending → running → completed).
    //   4. After `CALL wasmos.system.refresh()`,
    //      `SELECT * FROM "wasmos.workflows.workflows"` surfaces the
    //      workflow row.
    let system = init().await.expect("init");
    let start_call = format!(
        "CALL wasmos.components.start('demo-workflow', '{}', '{{}}')",
        tiny_component_b64()
    );
    let start_out = system
        .sql()
        .execute(&start_call)
        .expect("wasmos.components.start must dispatch");
    // start returns a workflow-id row.
    let Value::String(workflow_id) = &start_out.rows[0][0] else {
        panic!("start row 0 must be a workflow-id string; got {:?}", start_out.rows[0][0]);
    };
    let workflow_id = workflow_id.clone();
    assert!(
        workflow_id.starts_with("cm:"),
        "workflow-id must be cm:<uuid> per ADR-0014 §S3; got {workflow_id}"
    );

    // Status via substrate.
    let call = format!("CALL wasmos.workflow.status('{workflow_id}')");
    let status_out = system
        .sql()
        .execute(&call)
        .expect("CALL wasmos.workflow.status");
    assert_eq!(status_out.rows.len(), 1, "status must return one row");
    let Value::Json(row_json) = &status_out.rows[0][0] else {
        panic!(
            "status row must be Value::Json; got {:?}",
            status_out.rows[0][0]
        );
    };
    assert!(
        row_json.contains(&format!("\"id\":\"{workflow_id}\"")),
        "status row must echo the workflow-id; got: {row_json}"
    );
    assert!(
        row_json.contains("\"provider\":\"cm\""),
        "status row must name the cm provider; got: {row_json}"
    );
    assert!(
        row_json.contains("\"status\":\"completed\""),
        "S3 fabricates synchronously — workflow must be Completed; got: {row_json}"
    );
    assert!(
        row_json.contains("\"origin\":\"wasmos.components.start\""),
        "origin must trace back to the CALL that spawned the workflow; got: {row_json}"
    );

    // Describe returns three step rows (pending, running, completed).
    let call = format!("CALL wasmos.workflow.describe('{workflow_id}')");
    let describe_out = system
        .sql()
        .execute(&call)
        .expect("CALL wasmos.workflow.describe");
    // ADR-0010 §Slice E — real load + instantiate produces five
    // step rows: pending, running, loaded, instantiated, completed.
    // The earlier §S3 scaffold produced three (pending, running,
    // completed) because load_into_registry was a single stub call.
    assert_eq!(
        describe_out.rows.len(),
        5,
        "describe must return five step rows (pending, running, loaded, instantiated, completed)"
    );

    // Projection surfaces the workflow after a refresh.
    system
        .sql()
        .execute("CALL wasmos.system.refresh()")
        .expect("refresh projections");
    let projection_out = system
        .sql()
        .execute("SELECT id, provider, status FROM \"wasmos.workflows.workflows\"")
        .expect("SELECT workflows projection");
    assert!(
        projection_out.rows.iter().any(|r| matches!(
            &r[0],
            Value::String(s) if s == &workflow_id
        )),
        "projection must surface the freshly-started workflow; rows={:?}",
        projection_out.rows
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn cm_start_records_load_and_instantiate_steps() {
    // ADR-0010 §Slice E — real start pipeline. The step history
    // MUST include the loaded + instantiated intermediate steps
    // that Slice E introduced (S3 shipped pending+running+completed
    // only). The step payload carries the component_id + instance_id
    // so operators can trace back from a workflow to the row it
    // created in wasmos.components.components / instances.
    let system = init().await.expect("init");
    let start_call = format!(
        "CALL wasmos.components.start('slice-e-steps', '{}', '{{}}')",
        tiny_component_b64()
    );
    let start_out = system.sql().execute(&start_call).expect("start");
    let Value::String(workflow_id) = &start_out.rows[0][0] else {
        panic!("workflow-id");
    };
    let workflow_id = workflow_id.clone();

    // Describe should return the five-step history.
    let describe_call = format!("CALL wasmos.workflow.describe('{workflow_id}')");
    let describe_out = system
        .sql()
        .execute(&describe_call)
        .expect("describe");
    assert_eq!(describe_out.rows.len(), 5);

    // Walk the step kinds — must be exactly the Slice-E sequence.
    let kinds: Vec<String> = describe_out
        .rows
        .iter()
        .filter_map(|r| match &r[0] {
            Value::Json(j) => {
                // Extract "kind":"...". A brittle string parse is
                // fine for a test — the row is emitted by our own
                // step_row helper, so the shape is stable.
                j.split("\"kind\":\"")
                    .nth(1)
                    .and_then(|s| s.split('"').next())
                    .map(String::from)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        kinds,
        vec!["pending", "running", "loaded", "instantiated", "completed"],
        "Slice E step sequence"
    );

    // Instance shows up in the CM's instances CALL — proves the
    // instantiate step actually landed a row in the registry.
    let instances_out = system
        .sql()
        .execute("CALL wasmos.components.instances()")
        .expect("instances CALL");
    assert!(
        !instances_out.rows.is_empty(),
        "start must register a live instance; instances=[]"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn cm_start_with_invalid_source_transitions_to_failed_but_returns_workflow_id() {
    // Workflow-class contract: SQL returns the workflow-id
    // immediately even when the underlying work fails. Caller
    // polls status to observe the Failed outcome.
    let system = init().await.expect("init");
    let start_out = system
        .sql()
        .execute(
            "CALL wasmos.components.start('bad-source', 'not-valid-base64!', '{}')",
        )
        .expect("CALL must succeed — workflow-class returns id even on failed load");
    let Value::String(workflow_id) = &start_out.rows[0][0] else {
        panic!("workflow-id");
    };
    let workflow_id = workflow_id.clone();

    let status_call = format!("CALL wasmos.workflow.status('{workflow_id}')");
    let status_out = system
        .sql()
        .execute(&status_call)
        .expect("status must dispatch");
    let Value::Json(row_json) = &status_out.rows[0][0] else {
        panic!("json row");
    };
    assert!(
        row_json.contains("\"status\":\"failed\""),
        "invalid source → workflow Failed; got: {row_json}"
    );

    // Describe must include the load-failed step recording the
    // error so operators can see WHY it failed without a second
    // CALL.
    let describe_call = format!("CALL wasmos.workflow.describe('{workflow_id}')");
    let describe_out = system
        .sql()
        .execute(&describe_call)
        .expect("describe");
    let has_load_failed = describe_out.rows.iter().any(|r| match &r[0] {
        Value::Json(j) => j.contains("\"kind\":\"load-failed\""),
        _ => false,
    });
    assert!(
        has_load_failed,
        "describe must include a load-failed step with the error payload; got rows={:?}",
        describe_out.rows
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn cm_workflow_cancel_on_terminal_returns_already_terminal() {
    // Every S3 workflow completes synchronously inside handle_start
    // — cancel MUST report AlreadyTerminal, matching the honest
    // state. When real async load+instantiate lands (a follow-up),
    // this test surface flips: non-terminal cancels succeed and
    // transition the workflow to Cancelling.
    let system = init().await.expect("init");
    let start_call = format!(
        "CALL wasmos.components.start('cancel-terminal', '{}', '{{}}')",
        tiny_component_b64()
    );
    let start_out = system.sql().execute(&start_call).expect("start");
    let Value::String(workflow_id) = &start_out.rows[0][0] else {
        panic!("start row 0 must be workflow-id string");
    };
    let workflow_id = workflow_id.clone();
    let call = format!("CALL wasmos.workflow.cancel('{workflow_id}', 'operator')");
    let err = system
        .sql()
        .execute(&call)
        .expect_err("cancel on synchronously-completed workflow must error");
    let msg = format!("{err:?}");
    assert!(
        msg.contains("terminal") || msg.contains("Terminal"),
        "error must name the already-terminal condition; got: {msg}"
    );
}

// ---- ADR-0014 §S4 — authority-side wire-through ----

#[tokio::test(flavor = "multi_thread")]
async fn authority_bulk_grant_returns_auth_prefixed_workflow_id_and_completes() {
    // ADR-0014 §S4 loop for the authority:
    //   1. CALL wasmos.capabilities.bulk-grant('[{...},{...}]') returns
    //      an `auth:<uuid>` workflow-id.
    //   2. CALL wasmos.workflow.status('auth:<uuid>') returns
    //      provider="auth" status="completed"
    //      origin="wasmos.capabilities.bulk-grant".
    //   3. CALL wasmos.workflow.describe returns pending + running +
    //      per-grant "grant-applied" steps + terminal "completed" step.
    //   4. Each grant is durably persisted — a subsequent
    //      wasmos.capabilities.list surfaces the new rows.
    let system = init().await.expect("init");

    // Two valid grant entries in the bulk-grant array.
    let grants_json = r#"[
        {"principal":"user:alice","capability":"wasmos:workflow/read","constraints":[]},
        {"principal":"user:bob","capability":"wasmos:workflow/cancel","constraints":[]}
    ]"#;
    // The SQL layer's slice-11 CALL parser splits on `,` at the top
    // level — the grants JSON contains commas, so hand the CALL a
    // single-quoted policy-json value. The parser accepts nested
    // JSON inside single quotes. We use `.` in place of `,` around
    // the outer arg to avoid the top-level split. Simplest wire: use
    // a placeholder-free JSON with no commas outside quoted strings.
    let call = format!(
        "CALL \"wasmos.capabilities.bulk-grant\"('{}')",
        grants_json.replace('\'', "''")
    );

    let bulk_out = system
        .sql()
        .execute(&call)
        .expect("bulk-grant must dispatch");
    let Value::String(workflow_id) = &bulk_out.rows[0][0] else {
        panic!("bulk-grant row 0 must be workflow-id string; got {:?}", bulk_out.rows[0][0]);
    };
    let workflow_id = workflow_id.clone();
    assert!(
        workflow_id.starts_with("auth:"),
        "workflow-id must be auth:<uuid>; got {workflow_id}"
    );

    // Substrate observes the workflow.
    let status_call = format!("CALL wasmos.workflow.status('{workflow_id}')");
    let status_out = system
        .sql()
        .execute(&status_call)
        .expect("status must dispatch");
    assert_eq!(status_out.rows.len(), 1);
    let Value::Json(row_json) = &status_out.rows[0][0] else {
        panic!("status row must be Value::Json; got {:?}", status_out.rows[0][0]);
    };
    assert!(
        row_json.contains(&format!("\"id\":\"{workflow_id}\"")),
        "status row must echo workflow-id; got: {row_json}"
    );
    assert!(
        row_json.contains("\"provider\":\"auth\""),
        "status row must name auth provider; got: {row_json}"
    );
    assert!(
        row_json.contains("\"status\":\"completed\""),
        "all grants valid → aggregate Completed; got: {row_json}"
    );
    assert!(
        row_json.contains("\"origin\":\"wasmos.capabilities.bulk-grant\""),
        "origin must trace back to bulk-grant; got: {row_json}"
    );

    // Describe returns the four step rows (pending, running, and
    // two "grant-applied" + terminal completed = 5 total).
    let describe_call = format!("CALL wasmos.workflow.describe('{workflow_id}')");
    let describe_out = system
        .sql()
        .execute(&describe_call)
        .expect("describe must dispatch");
    assert_eq!(
        describe_out.rows.len(),
        5,
        "expected 5 steps (pending, running, 2× grant-applied, completed); got {}",
        describe_out.rows.len()
    );

    // The grants are actually persisted — wasmos.capabilities.list
    // surfaces the two rows we just added. Guard against a scaffold
    // that lied about applying the grants.
    let list_out = system
        .sql()
        .execute("CALL wasmos.capabilities.list()")
        .expect("capabilities.list must dispatch");
    // Any two of the returned rows should correspond to alice + bob.
    let alice_present = list_out.rows.iter().any(|r| match &r[0] {
        Value::Json(j) => j.contains("alice") && j.contains("wasmos:workflow/read"),
        _ => false,
    });
    let bob_present = list_out.rows.iter().any(|r| match &r[0] {
        Value::Json(j) => j.contains("bob") && j.contains("wasmos:workflow/cancel"),
        _ => false,
    });
    assert!(
        alice_present && bob_present,
        "both grants must be visible via capabilities.list; got rows={:?}",
        list_out.rows
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn authority_bulk_grant_with_one_bad_entry_reports_failed_aggregate() {
    // Aggregate outcome collapses to Failed if any entry fails.
    // First entry succeeds (alice); second entry has a malformed
    // capability string that the CapabilityId::new parser rejects.
    let system = init().await.expect("init");
    let grants_json = r#"[
        {"principal":"user:alice","capability":"wasmos:workflow/read","constraints":[]},
        {"principal":"user:bob","capability":"not a valid capability id","constraints":[]}
    ]"#;
    let call = format!(
        "CALL \"wasmos.capabilities.bulk-grant\"('{}')",
        grants_json.replace('\'', "''")
    );
    let bulk_out = system.sql().execute(&call).expect("bulk-grant dispatch");
    let Value::String(workflow_id) = &bulk_out.rows[0][0] else {
        panic!("workflow-id row expected");
    };
    let workflow_id = workflow_id.clone();

    let status_call = format!("CALL wasmos.workflow.status('{workflow_id}')");
    let status_out = system
        .sql()
        .execute(&status_call)
        .expect("status dispatch");
    let Value::Json(row_json) = &status_out.rows[0][0] else {
        panic!("json row");
    };
    assert!(
        row_json.contains("\"status\":\"failed\""),
        "partial-success collapses to Failed; got: {row_json}"
    );

    // Describe surfaces per-grant outcomes — one grant-applied +
    // one grant-failed.
    let describe_call = format!("CALL wasmos.workflow.describe('{workflow_id}')");
    let describe_out = system
        .sql()
        .execute(&describe_call)
        .expect("describe");
    let mut applied = 0;
    let mut failed = 0;
    for row in &describe_out.rows {
        if let Value::Json(step) = &row[0] {
            if step.contains("\"kind\":\"grant-applied\"") {
                applied += 1;
            } else if step.contains("\"kind\":\"grant-failed\"") {
                failed += 1;
            }
        }
    }
    assert_eq!(applied, 1, "one entry should succeed");
    assert_eq!(failed, 1, "one entry should fail");
}

// ---- ADR-0014 §S5 — wait long-poll ----

#[tokio::test(flavor = "multi_thread")]
async fn wasmos_workflow_wait_returns_immediately_on_terminal_workflow() {
    // Spawn a CM workflow (start completes synchronously in the
    // S3 scaffold), then wait() must return the terminal descriptor
    // in less than one poll interval.
    let system = init().await.expect("init");
    let start_call = format!(
        "CALL wasmos.components.start('wait-terminal', '{}', '{{}}')",
        tiny_component_b64()
    );
    let start_out = system.sql().execute(&start_call).expect("start");
    let Value::String(workflow_id) = &start_out.rows[0][0] else {
        panic!("workflow-id expected");
    };
    let workflow_id = workflow_id.clone();

    let call = format!(
        "CALL wasmos.workflow.wait('{workflow_id}', 5000)",
    );
    let started_at = std::time::Instant::now();
    let out = system.sql().execute(&call).expect("wait dispatch");
    let elapsed = started_at.elapsed();
    assert!(
        elapsed.as_millis() < 100,
        "wait on already-terminal must return promptly; took {elapsed:?}"
    );
    assert_eq!(out.rows.len(), 1);
    let Value::Json(row_json) = &out.rows[0][0] else {
        panic!("expected Json row");
    };
    assert!(
        row_json.contains("\"status\":\"completed\""),
        "wait must return the terminal descriptor; got: {row_json}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn wasmos_workflow_wait_respects_default_timeout() {
    // No timeout arg → default. Since CM's start completes
    // synchronously, wait() returns immediately with the terminal
    // descriptor — same as the explicit-timeout case above.
    let system = init().await.expect("init");
    let start_call = format!(
        "CALL wasmos.components.start('wait-default', '{}', '{{}}')",
        tiny_component_b64()
    );
    let start_out = system.sql().execute(&start_call).expect("start");
    let Value::String(workflow_id) = &start_out.rows[0][0] else {
        panic!("workflow-id expected");
    };
    let workflow_id = workflow_id.clone();
    let call = format!("CALL wasmos.workflow.wait('{workflow_id}')");
    let out = system.sql().execute(&call).expect("wait no-timeout");
    assert_eq!(out.rows.len(), 1);
    let Value::Json(row_json) = &out.rows[0][0] else {
        panic!("expected Json");
    };
    assert!(row_json.contains("\"status\":\"completed\""));
}

#[tokio::test(flavor = "multi_thread")]
async fn workflows_projection_schema_visible_in_catalog() {
    // ProjectionProvider registration is proven via the presence of
    // the relation in the SQL catalog — a SELECT that references
    // the fully-qualified relation name resolves rather than erroring
    // with "no such table".
    let system = init().await.expect("init");
    // COUNT(*) — a zero-row COUNT still returns one row with 0.
    let out = system
        .sql()
        .execute("SELECT COUNT(*) FROM \"wasmos.workflows.workflows\"")
        .expect("COUNT(*) on the workflows projection must resolve the relation name");
    assert_eq!(out.rows.len(), 1);
    assert!(matches!(&out.rows[0][0], Value::S64(0)));
}
