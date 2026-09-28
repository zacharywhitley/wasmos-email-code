//! Slice 0 of the wasmos-bindgen arc — hand-written target
//! shape for what a `wasmos::bindgen!` macro should emit.
//!
//! ## Purpose
//!
//! The bindgen arc's Slice 0 is a spike: pick a small WIT
//! world, hand-write the Rust code the emitter WOULD produce,
//! verify it compiles against `wasmos-runtime-api` and reads
//! naturally at the consumer surface. That proof-of-concept
//! is what this crate is.
//!
//! ## WIT this illustrates
//!
//! `wit/world.wit` (the reference-only WIT this crate
//! mirrors) declares:
//!
//! ```wit
//! package demo:example@0.1.0;
//!
//! interface greet {
//!     hello: func(name: string) -> string;
//! }
//!
//! world demo {
//!     import greet;
//!     export ping-pong: func(msg: string) -> string;
//! }
//! ```
//!
//! ## What Slice 1 replaces
//!
//! Everything in this file, generated instead by a real
//! `wasmos_runtime_bindgen::bindgen!` macro walking the WIT
//! AST. The consumer-facing surface (traits + struct + method
//! names) should stay recognizably the same.
//!
//! ## Not shipping
//!
//! `publish = false`. Deleted when Slice 6 (cross-adapter
//! test crate) subsumes it — that will exercise a real
//! generated world.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

/// The imported-interface half. A wasmos emitter walks each
/// interface in the world's `import` list and produces a
/// nested module tree matching the WIT package path:
/// `demo::example::greet` corresponds to
/// `demo:example/greet@0.1.0`.
pub mod demo {
    /// Corresponds to WIT package name `demo:example`.
    pub mod example {
        /// Corresponds to WIT interface `demo:example/greet@0.1.0`.
        pub mod greet {
            use ::async_trait::async_trait;
            use ::wasmos_runtime_api::{
                HostCall, HostCallContext, HostImports, RuntimeError, RuntimeResult, Value,
            };

            /// The trait consumer implementations satisfy.
            /// One method per WIT function.
            ///
            /// Generated per interface. Method names track WIT
            /// (kebab-case → snake_case).
            #[async_trait]
            pub trait Host: Send + Sync + 'static {
                /// Corresponds to WIT `hello: func(name: string) -> string`.
                async fn hello(&self, name: String) -> RuntimeResult<String>;
            }

            /// Register an implementation of the `greet`
            /// interface on `imports`. Returns the updated
            /// `HostImports` (owning-builder pattern matches
            /// [`HostImports::register`]'s existing shape).
            ///
            /// The interface name string is emitted as a
            /// compile-time constant so consumers can't
            /// mistype it — matches wasmtime bindgen's
            /// `add_to_linker::<T, F>()` pattern.
            pub fn add_to_host_imports<T: Host>(
                imports: HostImports,
                impl_: ::std::sync::Arc<T>,
            ) -> HostImports {
                imports.register(
                    IFACE_NAME,
                    ::std::sync::Arc::new(Dispatcher { impl_ })
                        as ::std::sync::Arc<dyn HostCall>,
                )
            }

            /// The WIT-canonical interface identity. Generated
            /// so consumers reading the module can match it to
            /// the WIT file, and so tests can assert against
            /// it without hardcoding.
            pub const IFACE_NAME: &str = "demo:example/greet@0.1.0";

            /// Dispatcher wraps the trait impl in a
            /// [`HostCall`] that decodes `Vec<Value>` args,
            /// invokes the typed trait method, and encodes
            /// the return.
            struct Dispatcher<T: Host> {
                impl_: ::std::sync::Arc<T>,
            }

            impl<T: Host> ::std::fmt::Debug for Dispatcher<T> {
                fn fmt(
                    &self,
                    f: &mut ::std::fmt::Formatter<'_>,
                ) -> ::std::fmt::Result {
                    f.debug_struct("demo::example::greet::Dispatcher")
                        .finish_non_exhaustive()
                }
            }

            #[async_trait]
            impl<T: Host> HostCall for Dispatcher<T> {
                async fn call(
                    &self,
                    _ctx: &mut HostCallContext<'_>,
                    method: &str,
                    args: Vec<Value>,
                ) -> RuntimeResult<Vec<Value>> {
                    // Emitter generates one `match` arm per WIT
                    // function in the interface.
                    match method {
                        "hello" => {
                            // Unpack args. Emitter generates one
                            // let-binding per WIT parameter,
                            // using the WIT type's Value shape.
                            if args.len() != 1 {
                                return Err(RuntimeError::msg(format!(
                                    "{IFACE_NAME}.hello: expected 1 argument, got {}",
                                    args.len()
                                )));
                            }
                            let mut args_iter = args.into_iter();
                            let name = match args_iter.next() {
                                Some(Value::String(s)) => s,
                                Some(other) => {
                                    return Err(RuntimeError::msg(format!(
                                        "{IFACE_NAME}.hello: arg 0 (name): expected string, got {other:?}",
                                    )));
                                }
                                None => unreachable!("length checked above"),
                            };

                            // Invoke the typed trait method.
                            let ret = self.impl_.hello(name).await?;

                            // Encode return. Emitter generates
                            // one Value construction per
                            // element in the WIT return tuple.
                            Ok(vec![Value::String(ret)])
                        }
                        other => Err(RuntimeError::msg(format!(
                            "{IFACE_NAME}: unknown method {other:?}",
                        ))),
                    }
                }
            }
        }
    }
}

/// The exported-world half. A wasmos emitter walks the
/// `world` block and produces a struct wrapping `&mut Instance`
/// with typed accessors per exported function / interface.
///
/// This is the guest-export side — consumers CALL these
/// methods; the wasm guest implements them.
///
/// Naming: WIT world name (kebab-case) → PascalCase struct
/// name.
pub struct Demo<'a> {
    instance: &'a mut ::wasmos_runtime_api::Instance,
}

impl<'a> Demo<'a> {
    /// Wrap an already-instantiated component in the typed
    /// world accessor. The `instance` must have been
    /// instantiated from a component that satisfies this
    /// world (matching imports + exports).
    ///
    /// Emitter provides `new` unconditionally. A future
    /// version could add `instantiate(&Runtime,
    /// &CompiledComponent, ExecutionContext) → Self` sugar
    /// that also wires the host imports; deferred to Slice 3
    /// design when we know the exact ergonomics we want.
    pub fn new(instance: &'a mut ::wasmos_runtime_api::Instance) -> Self {
        Self { instance }
    }

    /// Corresponds to WIT `export ping-pong: func(msg: string) -> string`.
    ///
    /// Emitter generates one `call_<name>` per top-level
    /// exported function. Method-in-exported-interface case
    /// (`world { export foo: interface { bar: func(...) -> ...; } }`)
    /// produces a nested accessor: `world.foo().bar(...)`.
    /// Deferred to Slice 3 (illustration TBD when we start
    /// exporting interfaces from a real fixture).
    pub async fn call_ping_pong(
        &mut self,
        msg: String,
    ) -> ::wasmos_runtime_api::RuntimeResult<String> {
        use ::wasmos_runtime_api::{RuntimeError, Value};

        let args = vec![Value::String(msg)];
        let out = self.instance.call_export("ping-pong", &args).await?;

        // Decode return. Emitter generates one accessor per
        // element in the WIT return tuple.
        let mut out_iter = out.into_iter();
        let ret = match out_iter.next() {
            Some(Value::String(s)) => s,
            Some(other) => {
                return Err(RuntimeError::msg(format!(
                    "ping-pong: expected string return, got {other:?}",
                )));
            }
            None => {
                return Err(RuntimeError::msg(
                    "ping-pong: expected 1 return value, got 0",
                ));
            }
        };
        Ok(ret)
    }
}

#[cfg(test)]
mod tests {
    //! Verification that the generated shape actually
    //! compiles as a consumer would use it.
    //!
    //! Doesn't run against a real adapter (that's Slice 6);
    //! this just proves the type-level story is sound.

    use super::demo::example::greet;
    use ::async_trait::async_trait;
    use ::wasmos_runtime_api::{
        HostImports, RuntimeResult,
    };

    /// A consumer's implementation of the `greet` interface.
    /// Trivial `hello` body — the point is the trait shape
    /// compiles, not what it does.
    struct MyGreetImpl;

    #[async_trait]
    impl greet::Host for MyGreetImpl {
        async fn hello(&self, name: String) -> RuntimeResult<String> {
            Ok(format!("hello, {name}"))
        }
    }

    #[test]
    fn add_to_host_imports_compiles() {
        // The exact call site a consumer would write:
        let imports = HostImports::new();
        let imports =
            greet::add_to_host_imports(imports, ::std::sync::Arc::new(MyGreetImpl));

        // Registration landed on the correct interface name.
        assert_eq!(
            greet::IFACE_NAME,
            "demo:example/greet@0.1.0"
        );
        assert!(imports.get(greet::IFACE_NAME).is_some());
    }

    #[test]
    fn host_trait_object_safe() {
        // `Host` is a supertrait for `Dispatcher<T: Host>`.
        // This test confirms it's usable with `Arc<T: Host>`.
        let _boxed: ::std::sync::Arc<dyn greet::Host> =
            ::std::sync::Arc::new(MyGreetImpl);
    }

    // NOTE: `Demo::call_ping_pong` roundtrip test lives in
    // Slice 6, where we'll have a real fixture component to
    // instantiate. For Slice 0, "compiles under the trait
    // signature" is the signal.
}
