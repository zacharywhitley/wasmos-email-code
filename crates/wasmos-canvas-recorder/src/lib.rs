//! Rust-side Canvas 2D provider — the ONE implementation serving
//! both JS (via Mohabi) and Python (via Sapera) through the
//! `browser:canvas-min/canvas@0.1.0` WIT interface.
//!
//! This provider is a RECORDER, not a renderer: each guest op
//! (`fillRect`, `moveTo`, `stroke`, …) is captured into a
//! `Vec<CanvasOp>` the test harness reads back. The two-layer
//! architecture [[two-layer-platform-interface]] is proven by
//! showing that Python Layer 2 (`wasmos.canvas`) and JS Layer 1
//! (`canvas.runtime-guest.mjs`) emit IDENTICAL op sequences for
//! equivalent drawing programs — same contract, same provider, two
//! language runtimes.
//!
//! The ops themselves have no state effect on the recorder; the
//! architectural claim is about the dispatch path, not pixels. A
//! future variant (`wasmos-canvas-tiny-skia` or similar) could
//! replay the recorded ops into an actual renderer.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use wasmos_runtime_api::{
    ExecutionContext, HostCall, HostCallContext, RuntimeError, RuntimeResult, Service, Value,
};

pub const INTERFACE_NAME: &str = "browser:canvas-min/canvas@0.1.0";
pub const RESOURCE_CONTEXT: &str = "context";

/// One captured 2D-context op. `context_rep` identifies which
/// resource the op targeted (so interleaved ops from independently
/// opened contexts stay distinguishable).
#[derive(Clone, Debug, PartialEq)]
pub enum CanvasOp {
    OpenContext { rep: u32 },
    SetFillStyle { rep: u32, value: String },
    SetStrokeStyle { rep: u32, value: String },
    SetLineWidth { rep: u32, value: f64 },
    ClearRect { rep: u32, x: f64, y: f64, w: f64, h: f64 },
    FillRect { rep: u32, x: f64, y: f64, w: f64, h: f64 },
    StrokeRect { rep: u32, x: f64, y: f64, w: f64, h: f64 },
    BeginPath { rep: u32 },
    MoveTo { rep: u32, x: f64, y: f64 },
    LineTo { rep: u32, x: f64, y: f64 },
    Stroke { rep: u32 },
    DropContext { rep: u32 },
}

/// Shared op log. Clone-share via `Arc<Mutex<_>>`; the test harness
/// drains it after the guest run.
#[derive(Clone, Default)]
pub struct CanvasRecorder {
    ops: Arc<Mutex<Vec<CanvasOp>>>,
    next_rep: Arc<Mutex<u32>>,
}

impl CanvasRecorder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn ops(&self) -> Vec<CanvasOp> {
        self.ops.lock().unwrap().clone()
    }

    pub fn clear(&self) {
        self.ops.lock().unwrap().clear();
    }

    fn record(&self, op: CanvasOp) {
        self.ops.lock().unwrap().push(op);
    }

    fn alloc_rep(&self) -> u32 {
        let mut g = self.next_rep.lock().unwrap();
        *g = g.checked_add(1).expect("recorder rep counter overflow");
        *g
    }
}

/// A `Service` wrapper so the recorder plugs into any
/// `ExecutionContext` the same way `SqliteService` does.
pub struct CanvasRecorderService {
    recorder: CanvasRecorder,
}

impl CanvasRecorderService {
    pub fn new(recorder: CanvasRecorder) -> Self {
        Self { recorder }
    }

    pub fn recorder(&self) -> CanvasRecorder {
        self.recorder.clone()
    }
}

impl Service for CanvasRecorderService {
    fn interfaces(&self) -> Vec<String> {
        vec![INTERFACE_NAME.to_string()]
    }

    fn bind(&self, ctx: &mut ExecutionContext) -> RuntimeResult<()> {
        let host: Arc<dyn HostCall> =
            Arc::new(CanvasHost { recorder: self.recorder.clone() });
        let existing = std::mem::take(&mut ctx.host_imports);
        ctx.host_imports = existing.register(INTERFACE_NAME, host);
        Ok(())
    }
}

/// `HostCall` for `browser:canvas-min/canvas@0.1.0`. Dispatches
/// each method by name and records the op.
struct CanvasHost {
    recorder: CanvasRecorder,
}

impl CanvasHost {
    fn ctx_rep(&self, ctx: &mut HostCallContext<'_>, args: &[Value]) -> RuntimeResult<u32> {
        let v = args
            .first()
            .ok_or_else(|| RuntimeError::msg("canvas: missing self resource arg"))?;
        ctx.resource_rep(v)
    }
}

fn arg_string(args: &[Value], idx: usize, who: &str) -> RuntimeResult<String> {
    match args.get(idx) {
        Some(Value::String(s)) => Ok(s.clone()),
        other => Err(RuntimeError::msg(format!(
            "canvas: {who} expected string at args[{idx}], got {other:?}"
        ))),
    }
}

fn arg_f64(args: &[Value], idx: usize, who: &str) -> RuntimeResult<f64> {
    match args.get(idx) {
        Some(Value::F64(x)) => Ok(*x),
        other => Err(RuntimeError::msg(format!(
            "canvas: {who} expected f64 at args[{idx}], got {other:?}"
        ))),
    }
}

#[async_trait]
impl HostCall for CanvasHost {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        match method {
            // Static constructor.
            "[static]context.open" => {
                let rep = self.recorder.alloc_rep();
                self.recorder.record(CanvasOp::OpenContext { rep });
                let handle = ctx.new_host_resource(INTERFACE_NAME, RESOURCE_CONTEXT, rep)?;
                Ok(vec![handle])
            }
            // Attribute setters (void returns = empty Vec).
            "[method]context.set-fill-style" => {
                let rep = self.ctx_rep(ctx, &args)?;
                let value = arg_string(&args, 1, method)?;
                self.recorder.record(CanvasOp::SetFillStyle { rep, value });
                Ok(vec![])
            }
            "[method]context.set-stroke-style" => {
                let rep = self.ctx_rep(ctx, &args)?;
                let value = arg_string(&args, 1, method)?;
                self.recorder.record(CanvasOp::SetStrokeStyle { rep, value });
                Ok(vec![])
            }
            "[method]context.set-line-width" => {
                let rep = self.ctx_rep(ctx, &args)?;
                let value = arg_f64(&args, 1, method)?;
                self.recorder.record(CanvasOp::SetLineWidth { rep, value });
                Ok(vec![])
            }
            // Rects.
            "[method]context.clear-rect" => {
                let rep = self.ctx_rep(ctx, &args)?;
                let (x, y, w, h) = four_coords(&args, method)?;
                self.recorder.record(CanvasOp::ClearRect { rep, x, y, w, h });
                Ok(vec![])
            }
            "[method]context.fill-rect" => {
                let rep = self.ctx_rep(ctx, &args)?;
                let (x, y, w, h) = four_coords(&args, method)?;
                self.recorder.record(CanvasOp::FillRect { rep, x, y, w, h });
                Ok(vec![])
            }
            "[method]context.stroke-rect" => {
                let rep = self.ctx_rep(ctx, &args)?;
                let (x, y, w, h) = four_coords(&args, method)?;
                self.recorder.record(CanvasOp::StrokeRect { rep, x, y, w, h });
                Ok(vec![])
            }
            // Path ops.
            "[method]context.begin-path" => {
                let rep = self.ctx_rep(ctx, &args)?;
                self.recorder.record(CanvasOp::BeginPath { rep });
                Ok(vec![])
            }
            "[method]context.move-to" => {
                let rep = self.ctx_rep(ctx, &args)?;
                let x = arg_f64(&args, 1, method)?;
                let y = arg_f64(&args, 2, method)?;
                self.recorder.record(CanvasOp::MoveTo { rep, x, y });
                Ok(vec![])
            }
            "[method]context.line-to" => {
                let rep = self.ctx_rep(ctx, &args)?;
                let x = arg_f64(&args, 1, method)?;
                let y = arg_f64(&args, 2, method)?;
                self.recorder.record(CanvasOp::LineTo { rep, x, y });
                Ok(vec![])
            }
            "[method]context.stroke" => {
                let rep = self.ctx_rep(ctx, &args)?;
                self.recorder.record(CanvasOp::Stroke { rep });
                Ok(vec![])
            }
            other => Err(RuntimeError::msg(format!(
                "canvas-recorder: unknown method {other:?} on {INTERFACE_NAME}"
            ))),
        }
    }

    async fn on_resource_drop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        resource_name: &str,
        rep: u32,
    ) -> RuntimeResult<()> {
        match resource_name {
            RESOURCE_CONTEXT => {
                self.recorder.record(CanvasOp::DropContext { rep });
                Ok(())
            }
            other => Err(RuntimeError::msg(format!(
                "canvas-recorder: unknown resource on drop: {other:?}"
            ))),
        }
    }
}

fn four_coords(args: &[Value], who: &str) -> RuntimeResult<(f64, f64, f64, f64)> {
    Ok((
        arg_f64(args, 1, who)?,
        arg_f64(args, 2, who)?,
        arg_f64(args, 3, who)?,
        arg_f64(args, 4, who)?,
    ))
}

// Silence "unused" when the crate is used purely as a Service
// consumer that never touches the lower-level types.
#[allow(dead_code)]
fn _assert_service_object_safe() {
    fn takes_service(_: &dyn Service) {}
    let _ = takes_service as fn(&dyn Service);
}

#[allow(dead_code)]
fn _assert_hostcall_object_safe() {
    fn takes_hostcall(_: Arc<dyn HostCall>) {}
    let _ = takes_hostcall as fn(Arc<dyn HostCall>);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorder_accumulates_ops() {
        let r = CanvasRecorder::new();
        r.record(CanvasOp::OpenContext { rep: 1 });
        r.record(CanvasOp::FillRect {
            rep: 1,
            x: 10.0,
            y: 20.0,
            w: 30.0,
            h: 40.0,
        });
        let ops = r.ops();
        assert_eq!(ops.len(), 2);
        assert!(matches!(ops[0], CanvasOp::OpenContext { rep: 1 }));
        assert!(matches!(ops[1], CanvasOp::FillRect { rep: 1, .. }));
    }

    #[test]
    fn service_registers_under_canvas_iface() {
        let svc = CanvasRecorderService::new(CanvasRecorder::new());
        assert_eq!(svc.interfaces(), vec![INTERFACE_NAME.to_string()]);
    }

    #[test]
    fn recorder_reps_are_monotonic() {
        let r = CanvasRecorder::new();
        assert_eq!(r.alloc_rep(), 1);
        assert_eq!(r.alloc_rep(), 2);
        assert_eq!(r.alloc_rep(), 3);
    }
}
