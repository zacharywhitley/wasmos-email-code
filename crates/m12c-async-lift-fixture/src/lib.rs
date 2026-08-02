//! M12c call-export async-lift fixture.
//!
//! Two `async func`s that call `task.return` from the lift body.
//! Deliberately minimal — see `wit/fixture.wit` for the surface and
//! `docs/m12c-call-export-async-lift.md` §10 for what is intentionally
//! NOT covered.
//!
//! Extended with bisection surface (task #5 follow-up): five more
//! async funcs isolating each shape (Result, stream creation, owned
//! resource return, Result-of-resource, stream-then-resource) so the
//! counter's mount trap can be pinned to a specific runtime gap.
//!
//! The `#[cfg(target_family = "wasm")]` gate mirrors adapter-wasm-cm's
//! pattern so host-side `cargo check` compiles a stub cdylib without
//! wit-bindgen codegen (which needs the wasm32 target's `alloc` shim).

#[cfg(not(target_family = "wasm"))]
pub fn _placeholder() {}

#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        world: "async-lift-fixture",
        path: "../../crates/m12c-async-lift-fixture/wit",
        generate_all,
    });

    use core::cell::{Cell, RefCell};

    use exports::wasm_cm_test::m12c_call_export::fixture::{
        BarInput, BarOutput, CounterShapeRes, Guest, GuestCounterShapeRes,
        GuestResourceWithStream, GuestResourceX, MessageEnvelope, ResourceWithStream, ResourceX,
    };

    struct Fixture;

    impl Guest for Fixture {
        type ResourceX = ResourceXImpl;
        type ResourceWithStream = ResourceWithStreamImpl;
        type CounterShapeRes = CounterShapeResImpl;

        async fn foo(input: u32) -> u32 {
            input.wrapping_add(1)
        }

        async fn bar(input: BarInput) -> BarOutput {
            if input.a == 0 {
                BarOutput::Err(input.b)
            } else {
                let b_len = u32::try_from(input.b.chars().count()).unwrap_or(u32::MAX);
                BarOutput::Ok(input.a.wrapping_mul(b_len))
            }
        }

        // Fixture 18 — Result<u32, string> on the scalar async path.
        async fn foo_result_scalar(input: u32) -> Result<u32, String> {
            if input == 0 {
                Err(String::from("zero"))
            } else {
                Ok(input.wrapping_add(1))
            }
        }

        // Fixture 19 — create a stream in the lift body, ignore it,
        // task.return a scalar. Isolates stream-creation from use.
        async fn foo_stream_only() -> u32 {
            let (_w, _r) = wit_stream::new::<u8>();
            42
        }

        // Fixture 20 — return an owned resource. The lift body
        // constructs a ResourceX and hands its `own<T>` handle back.
        async fn foo_return_resource() -> ResourceX {
            ResourceX::new(ResourceXImpl { seed: Cell::new(7) })
        }

        // Fixture 21 — the counter's mount shape.
        async fn foo_result_resource() -> Result<ResourceX, String> {
            Ok(ResourceX::new(ResourceXImpl { seed: Cell::new(9) }))
        }

        // Fixture 22 — closest to the counter. Constructs a stream in
        // the lift body, hands it (implicitly, via the resource
        // ctor) to a ResourceWithStream, task.returns the owned
        // handle in a Result.
        async fn foo_full() -> Result<ResourceWithStream, String> {
            let (_w, _r) = wit_stream::new::<u8>();
            Ok(ResourceWithStream::new(ResourceWithStreamImpl {
                v: Cell::new(11),
            }))
        }

        // Fixture 23 — mirrors counter mount exactly. Stream payload
        // is `record message-envelope` (matches counter's PatchSet
        // richness); the writer + reader are MOVED into the returned
        // resource's RefCell fields instead of dropped in the lift.
        async fn foo_counter_shape() -> Result<CounterShapeRes, String> {
            let (writer, reader) = wit_stream::new::<MessageEnvelope>();
            Ok(CounterShapeRes::new(CounterShapeResImpl {
                v: Cell::new(21),
                writer: RefCell::new(Some(writer)),
                reader: RefCell::new(Some(reader)),
            }))
        }

        // Fixture 24 (task #15) — YIELD mid-body. spawn_local a task
        // that writes, then await a read on the empty stream. The
        // read `.await` forces wit-bindgen's async_support to
        // context_set(FutureState*), suspend the current task,
        // schedule the callback via the runtime's dispatch loop,
        // resume when the spawned writer writes, and read back the
        // FutureState* via context_get in the callback path.
        //
        // If the runtime's context slot survives the yield boundary
        // correctly, this returns 777. If not — same class of trap
        // the browser hits on mount.
        async fn foo_yielding() -> u32 {
            let (mut w, mut r) = wit_stream::new::<u8>();
            wit_bindgen::spawn_local(async move {
                let _ = w.write(vec![42u8]).await;
            });
            let buf: Vec<u8> = Vec::new();
            let (_status, filled) = r.read(buf).await;
            if filled.is_empty() { 0 } else { u32::from(filled[0]) }
        }
    }

    pub struct ResourceXImpl {
        seed: Cell<u32>,
    }

    impl GuestResourceX for ResourceXImpl {
        fn new(seed: u32) -> Self {
            Self {
                seed: Cell::new(seed),
            }
        }

        fn tick(&self) -> u32 {
            let s = self.seed.get();
            self.seed.set(s.wrapping_add(1));
            s
        }
    }

    pub struct ResourceWithStreamImpl {
        v: Cell<u32>,
    }

    impl GuestResourceWithStream for ResourceWithStreamImpl {
        fn new() -> Self {
            Self { v: Cell::new(0) }
        }

        fn value(&self) -> u32 {
            self.v.get()
        }

        fn subscribe(&self) -> wit_bindgen::StreamReader<u8> {
            let (_w, r) = wit_stream::new::<u8>();
            r
        }
    }

    pub struct CounterShapeResImpl {
        v: Cell<u32>,
        writer: RefCell<Option<wit_bindgen::StreamWriter<MessageEnvelope>>>,
        reader: RefCell<Option<wit_bindgen::StreamReader<MessageEnvelope>>>,
    }

    impl GuestCounterShapeRes for CounterShapeResImpl {
        fn new(seed: u32) -> Self {
            let (writer, reader) = wit_stream::new::<MessageEnvelope>();
            Self {
                v: Cell::new(seed),
                writer: RefCell::new(Some(writer)),
                reader: RefCell::new(Some(reader)),
            }
        }

        fn value(&self) -> u32 {
            self.v.get()
        }

        fn subscribe(&self) -> wit_bindgen::StreamReader<MessageEnvelope> {
            self.reader
                .borrow_mut()
                .take()
                .unwrap_or_else(|| {
                    let (_w, r) = wit_stream::new::<MessageEnvelope>();
                    r
                })
        }
    }

    export!(Fixture);
}
