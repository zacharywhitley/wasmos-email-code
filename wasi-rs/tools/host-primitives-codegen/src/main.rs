//! Codegen for the `wasip2:host/primitives` boundary.
//!
//! Reads `wit/host-primitives.wit` with `wit-parser`, walks the sole
//! `primitives` interface, and emits two files:
//!
//! * `crates/wasi-p2-common/src/generated_host_primitives.rs` — a Rust
//!   `extern "C"` block (wasm targets) plus matching `unimplemented!`
//!   stubs (host targets).
//! * `adapters/endive/src/main/java/run/tegmentum/wasip2/endive/generated/HostPrimitivesInterface.java`
//!   — a Java interface with one method per WIT operation.
//!
//! ## Determinism
//!
//! Function iteration order comes from `wit-parser`'s `IndexMap`, which
//! preserves declaration order. All name mangling, formatting, and
//! newlines are byte-for-byte stable across reruns.
//!
//! ## Shape support
//!
//! The generator understands only the shapes that appear in
//! `host-primitives.wit`. Anything else — a new WIT primitive shape,
//! an unknown record layout — hard-fails, on purpose: that is the
//! drift alarm the whole exercise is here to raise.

#![deny(missing_docs)]

use anyhow::{anyhow, bail, Context, Result};
use std::fmt::Write;
use std::path::{Path, PathBuf};

use wit_parser::{
    Function, Param, Resolve, Result_, Tuple, Type, TypeDefKind, TypeId,
};

/// Snake-case name of the Wasm import module every guest sees.
const HOST_MODULE: &str = "wasip2_host";

/// Doc-comment banner stamped into every generated file. Reworded here
/// centrally so a doc tweak stays a one-line diff.
const GEN_BANNER: &str =
    "GENERATED — do not edit; regenerate via `just codegen`.";

fn main() -> Result<()> {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let repo_root = Path::new(manifest_dir)
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| anyhow!("cannot derive repo root from {manifest_dir}"))?;

    let wit_path = repo_root.join("wit/host-primitives.wit");
    let rust_out = repo_root.join("crates/wasi-p2-common/src/generated_host_primitives.rs");
    let java_out = repo_root
        .join("adapters/endive/src/main/java/run/tegmentum/wasip2/endive/generated")
        .join("HostPrimitivesInterface.java");

    let contents = std::fs::read_to_string(&wit_path)
        .with_context(|| format!("reading {}", wit_path.display()))?;

    let mut resolve = Resolve::new();
    let pkg_id = resolve
        .push_str(&wit_path, &contents)
        .with_context(|| format!("parsing {}", wit_path.display()))?;
    let pkg = &resolve.packages[pkg_id];
    let iface_id = *pkg
        .interfaces
        .get("primitives")
        .ok_or_else(|| anyhow!("expected `interface primitives` in host-primitives.wit"))?;
    let iface = &resolve.interfaces[iface_id];

    let mut compiled: Vec<CompiledFn> = Vec::with_capacity(iface.functions.len());
    for (name, func) in &iface.functions {
        compiled.push(
            compile_function(name, func, &resolve)
                .with_context(|| format!("compiling `{name}`"))?,
        );
    }

    let rust_src = emit_rust(&compiled);
    let java_src = emit_java(&compiled);

    write_if_changed(&rust_out, &rust_src)?;
    write_if_changed(&java_out, &java_src)?;
    Ok(())
}

// -------------------------------------------------------------------
// Intermediate representation.
// -------------------------------------------------------------------

/// One WIT function, fully lowered to the two target-language shapes.
struct CompiledFn {
    /// Original WIT name, kebab-case (e.g. `"env-get-at"`).
    wit_name: String,
    /// WIT-level doc-comment (already trimmed).
    docs: String,
    /// One or more C ABI functions this expands to (a WIT `string`
    /// return, for example, expands to a `_len`/`_read` pair).
    cabi: Vec<CabiFn>,
    /// Java-side signature. Exactly one per WIT function.
    java: JavaMethod,
}

/// A single `extern "C"` entry.
struct CabiFn {
    /// snake_case name.
    name: String,
    /// Optional documentation string (empty = none).
    doc: String,
    /// Parameter list, in order.
    params: Vec<CabiParam>,
    /// Return type.
    ret: CabiRet,
}

/// Named parameter for a C ABI signature.
struct CabiParam {
    /// snake_case Rust identifier.
    name: String,
    /// Physical type.
    ty: CabiType,
}

/// Physical types the generator emits. Kept intentionally narrow: the
/// boundary is scalar-only.
enum CabiType {
    /// `u32`.
    U32,
    /// `u64`.
    U64,
    /// `*const u8`.
    ConstU8Ptr,
    /// `*mut u8`.
    MutU8Ptr,
}

/// Return kinds the generator emits.
enum CabiRet {
    /// No return value.
    Unit,
    /// `u32`.
    U32,
    /// `u64`.
    U64,
    /// `i32` — used for `result<...>` returns (negative = error).
    I32,
    /// `i64` — used for `result<option<u32>, host-error>`.  Wire:
    /// negative → error code (host-error, i32-cast); non-negative →
    /// bit 32 (`1 << 32`) is the present flag (1 = Some, 0 = None)
    /// and bits 0..32 carry the u32 value.  Unambiguous because
    /// error codes are small negatives and the max positive value
    /// with only low 32 bits set (`0x_FFFF_FFFF`) still fits below
    /// the present flag.
    I64,
    /// `!` — used for `proc-exit`.
    NoReturn,
}

/// Java-side method signature. There is exactly one per WIT function.
struct JavaMethod {
    /// camelCase name.
    name: String,
    /// Documentation.
    doc: String,
    /// Parameter list.
    params: Vec<JavaParam>,
    /// Return type.
    ret: JavaType,
}

/// Named parameter for a Java signature.
struct JavaParam {
    /// camelCase identifier.
    name: String,
    /// Physical type.
    ty: JavaType,
}

/// Java-side types.
#[derive(Clone)]
enum JavaType {
    /// `void`.
    Void,
    /// `int` — used for u32/s32.
    Int,
    /// `long` — used for u64.
    Long,
    /// `byte[]` — used for `string` / `list<u8>` / `option<string>`.
    ByteArray,
    /// `boolean` — used for `bool`. Wire-level u32 (0/1) on the C ABI.
    Boolean,
    /// `FsStat` — used for `result<fs-stat-result, host-error>`.
    FsStat,
    /// `NetEndpoint` — used for `result<net-endpoint, host-error>`.
    NetEndpoint,
    /// `RecvFrom` — used for `net-udp-recv-from`.  Carries the
    /// datagram bytes plus the sender endpoint.
    RecvFrom,
    /// `NetEndpoint[]` — used for `net-dns-resolve`.
    NetEndpointList,
}

// -------------------------------------------------------------------
// Compile: WIT → intermediate representation.
// -------------------------------------------------------------------

fn compile_function(name: &str, func: &Function, resolve: &Resolve) -> Result<CompiledFn> {
    let docs = docs_of(func.docs.contents.as_ref());
    let rust_name = kebab_to_snake(name);
    let java_name = kebab_to_camel(name);

    // A few WIT signatures don't fit any general pattern; handle them
    // one-off and short-circuit. Doing this by WIT name is honest —
    // the generator is deliberately targeted at host-primitives, not
    // a universal WIT-to-C-ABI translator.
    if name == "env-get-at" {
        return compile_env_get_at(&docs, func, resolve);
    }
    if name == "env-lookup" {
        return Ok(compile_env_lookup(&docs));
    }
    if name == "random-get-bytes" {
        return Ok(compile_random_get_bytes(&docs));
    }
    if name == "fs-stat" {
        return Ok(compile_fs_stat(&docs));
    }
    if name == "fs-stat-at" {
        return Ok(compile_fs_stat_at(&docs));
    }
    if matches!(
        name,
        "net-tcp-local-addr" | "net-tcp-remote-addr" | "net-udp-local-addr" | "net-udp-remote-addr"
    ) {
        return Ok(compile_net_endpoint_return(name, &docs));
    }
    if name == "net-udp-send-to" {
        return Ok(compile_net_udp_send_to(&docs));
    }
    if name == "net-udp-recv-from" {
        return Ok(compile_net_udp_recv_from(&docs));
    }
    if name == "net-dns-resolve" {
        return Ok(compile_net_dns_resolve(&docs));
    }

    // General patterns.
    let (cabi_params, java_params, produces_ptr_len_from_str) =
        lower_params(&func.params, resolve)?;

    let result_ty = single_result(&func.result)?;

    // Case A/B: proc-exit / no-result. `proc-exit` is the only WIT op
    // that "returns" `!`; the WIT-level convention (see the doc) is a
    // by-name rule.
    if result_ty.is_none() {
        let ret = if name == "proc-exit" {
            CabiRet::NoReturn
        } else {
            CabiRet::Unit
        };
        return Ok(CompiledFn {
            wit_name: name.to_string(),
            docs: docs.clone(),
            cabi: vec![CabiFn {
                name: rust_name,
                doc: String::new(),
                params: cabi_params,
                ret,
            }],
            java: JavaMethod {
                name: java_name,
                doc: docs,
                params: java_params,
                ret: JavaType::Void,
            },
        });
    }
    let result_ty = result_ty.expect("checked");

    // Case C: scalar return.
    if let Some(cabi_ret) = scalar_cabi_ret(&result_ty) {
        return Ok(CompiledFn {
            wit_name: name.to_string(),
            docs: docs.clone(),
            cabi: vec![CabiFn {
                name: rust_name,
                doc: String::new(),
                params: cabi_params,
                ret: cabi_ret,
            }],
            java: JavaMethod {
                name: java_name,
                doc: docs,
                params: java_params,
                ret: scalar_java_ret(&result_ty).expect("scalar covered above"),
            },
        });
    }

    // Case D: `string` return → decompose into `_len` + `_read` pair.
    if matches!(result_ty, Type::String) {
        // A `string` return is only allowed when no string param was
        // already decomposed — otherwise we'd need an out-of-band
        // convention for which "_len"/"_read" belongs to which param.
        if produces_ptr_len_from_str {
            bail!("string return combined with string param is not supported");
        }
        let len_name = format!("{rust_name}_len");
        let read_name = format!("{rust_name}_read");
        let mut read_params = cabi_params.clone_v();
        read_params.push(CabiParam {
            name: "out_ptr".into(),
            ty: CabiType::MutU8Ptr,
        });
        read_params.push(CabiParam {
            name: "out_cap".into(),
            ty: CabiType::U32,
        });
        return Ok(CompiledFn {
            wit_name: name.to_string(),
            docs: docs.clone(),
            cabi: vec![
                CabiFn {
                    name: len_name,
                    doc: format!("Length in bytes of the string produced by `{name}`."),
                    params: cabi_params.clone_v(),
                    ret: CabiRet::U32,
                },
                CabiFn {
                    name: read_name,
                    doc: format!(
                        "Copies the string produced by `{name}` into `out_ptr[..out_cap]`, \
                         returning bytes written."
                    ),
                    params: read_params,
                    ret: CabiRet::U32,
                },
            ],
            java: JavaMethod {
                name: java_name,
                doc: docs,
                params: java_params,
                ret: JavaType::ByteArray,
            },
        });
    }

    // Case E: `result<...>` returns.
    if let Some(res) = as_result(&result_ty, resolve) {
        let (ok_ty, _err_ty) = (res.ok.as_ref(), res.err.as_ref());
        // result<_, host-error> → i32 (0 = success, negative = error).
        if ok_ty.is_none() {
            return Ok(CompiledFn {
                wit_name: name.to_string(),
                docs: docs.clone(),
                cabi: vec![CabiFn {
                    name: rust_name,
                    doc: String::new(),
                    params: cabi_params,
                    ret: CabiRet::I32,
                }],
                java: JavaMethod {
                    name: java_name,
                    doc: docs,
                    params: java_params,
                    ret: JavaType::Int,
                },
            });
        }
        let ok = ok_ty.expect("checked");
        // result<u32, host-error> → i32.
        if matches!(ok, Type::U32) {
            return Ok(CompiledFn {
                wit_name: name.to_string(),
                docs: docs.clone(),
                cabi: vec![CabiFn {
                    name: rust_name,
                    doc: String::new(),
                    params: cabi_params,
                    ret: CabiRet::I32,
                }],
                java: JavaMethod {
                    name: java_name,
                    doc: docs,
                    params: java_params,
                    ret: JavaType::Int,
                },
            });
        }
        // result<u64, host-error> → i32 status + writes 8 bytes to
        // out_ptr on success (same pattern as fs-stat's 24-byte
        // payload but scaled down).  A single-scalar wire can't fit
        // "u64 or negative error" without losing the top bit; the
        // out_ptr encoding stays honest.  Java surfaces this as
        // `long` — negative sentinel `Long.MIN_VALUE` on error, since
        // the actual value already occupies the full u64 range.
        if matches!(ok, Type::U64) {
            let mut params = cabi_params;
            params.push(CabiParam { name: "out_ptr".into(), ty: CabiType::MutU8Ptr });
            return Ok(CompiledFn {
                wit_name: name.to_string(),
                docs: docs.clone(),
                cabi: vec![CabiFn {
                    name: rust_name,
                    doc: "Writes 8 bytes little-endian to `out_ptr` on success; \
                         returns 0 or a negative host-error code.".into(),
                    params,
                    ret: CabiRet::I32,
                }],
                java: JavaMethod {
                    name: java_name,
                    doc: docs,
                    params: java_params,
                    ret: JavaType::Long,
                },
            });
        }
        // result<string, host-error> → decompose into `_len` (i32; negative
        // is a host-error code, non-negative is byte length) + `_read`
        // (u32; bytes actually written into out_ptr[..out_cap]). Same
        // (len, read) shape as the bare `string` return in Case D, but
        // the len side widens to i32 to carry the error sentinel.
        if matches!(ok, Type::String) {
            // Unlike the bare-`string`-return case, the `_len`/`_read`
            // names here are prefixed with the WIT function name
            // (`fs_readlink_at_len`, `fs_readlink_at_read`) — so
            // co-existing with a string param that lowers to
            // `{base}_ptr` / `{base}_len` never collides.
            let _ = produces_ptr_len_from_str;
            let len_name = format!("{rust_name}_len");
            let read_name = format!("{rust_name}_read");
            let mut read_params = cabi_params.clone_v();
            read_params.push(CabiParam { name: "out_ptr".into(), ty: CabiType::MutU8Ptr });
            read_params.push(CabiParam { name: "out_cap".into(), ty: CabiType::U32 });
            return Ok(CompiledFn {
                wit_name: name.to_string(),
                docs: docs.clone(),
                cabi: vec![
                    CabiFn {
                        name: len_name,
                        doc: format!(
                            "Length in bytes of the string produced by `{name}`, or a \
                             negative host-error code on failure."
                        ),
                        params: cabi_params.clone_v(),
                        ret: CabiRet::I32,
                    },
                    CabiFn {
                        name: read_name,
                        doc: format!(
                            "Copies the string produced by `{name}` into `out_ptr[..out_cap]`, \
                             returning bytes written."
                        ),
                        params: read_params,
                        ret: CabiRet::U32,
                    },
                ],
                java: JavaMethod {
                    name: java_name,
                    doc: docs,
                    params: java_params,
                    ret: JavaType::ByteArray,
                },
            });
        }
        // result<option<u32>, host-error> → single i64. See
        // CabiRet::I64 doc for the encoding.
        if is_option_of_u32(ok, resolve) {
            return Ok(CompiledFn {
                wit_name: name.to_string(),
                docs: docs.clone(),
                cabi: vec![CabiFn {
                    name: rust_name,
                    doc: "Wire: negative → host-error code; \
                         non-negative → `bit32 = present flag`, \
                         `low32 = value` when present.".into(),
                    params: cabi_params,
                    ret: CabiRet::I64,
                }],
                java: JavaMethod {
                    name: java_name,
                    doc: docs,
                    params: java_params,
                    ret: JavaType::Long,
                },
            });
        }
        // result<list<u8>, host-error> → out_ptr / out_cap; i32 written.
        //
        // WIT convention: a `max-len: u32` param on a byte-list-returning
        // op is a semantic hint for the buffer size. The C ABI encodes
        // that same hint as `out_cap`, so we drop the WIT-level `max-len`
        // from the extern signature. The Java side keeps it — callers
        // there really do call `streamStdinRead(maxLen)`.
        if is_list_of_u8(ok, resolve) {
            let mut params: Vec<CabiParam> = cabi_params
                .into_iter()
                .filter(|p| p.name != "max_len")
                .collect();
            params.push(CabiParam {
                name: "out_ptr".into(),
                ty: CabiType::MutU8Ptr,
            });
            params.push(CabiParam {
                name: "out_cap".into(),
                ty: CabiType::U32,
            });
            return Ok(CompiledFn {
                wit_name: name.to_string(),
                docs: docs.clone(),
                cabi: vec![CabiFn {
                    name: rust_name,
                    doc: String::new(),
                    params,
                    ret: CabiRet::I32,
                }],
                java: JavaMethod {
                    name: java_name,
                    doc: docs,
                    params: java_params,
                    ret: JavaType::ByteArray,
                },
            });
        }
        bail!("unsupported result<ok> shape: {ok:?}");
    }

    bail!("unsupported return shape: {result_ty:?}");
}

/// `env-get-at: func(index: u32) -> tuple<string, string>` →
/// (`env_name_len`, `env_name_read`, `env_value_len`, `env_value_read`).
fn compile_env_get_at(docs: &str, func: &Function, resolve: &Resolve) -> Result<CompiledFn> {
    // Shape check: exactly one u32 arg, tuple<string, string> return.
    if func.params.len() != 1 || !matches!(func.params[0].ty, Type::U32) {
        bail!("env-get-at: expected (index: u32), got {:?}", func.params);
    }
    let result = single_result(&func.result)?
        .ok_or_else(|| anyhow!("env-get-at: expected a return type"))?;
    let tuple = as_tuple(&result, resolve)
        .ok_or_else(|| anyhow!("env-get-at: expected tuple<string, string>"))?;
    if tuple.types.len() != 2
        || !matches!(tuple.types[0], Type::String)
        || !matches!(tuple.types[1], Type::String)
    {
        bail!("env-get-at: tuple must be exactly <string, string>");
    }

    let mut cabi = Vec::new();
    for tag in ["name", "value"] {
        cabi.push(CabiFn {
            name: format!("env_{tag}_len"),
            doc: format!("Length in bytes of the {tag} at env index."),
            params: vec![CabiParam { name: "index".into(), ty: CabiType::U32 }],
            ret: CabiRet::U32,
        });
        cabi.push(CabiFn {
            name: format!("env_{tag}_read"),
            doc: format!("Copy the {tag} of the env entry at `index` into `out_ptr[..out_cap]`."),
            params: vec![
                CabiParam { name: "index".into(), ty: CabiType::U32 },
                CabiParam { name: "out_ptr".into(), ty: CabiType::MutU8Ptr },
                CabiParam { name: "out_cap".into(), ty: CabiType::U32 },
            ],
            ret: CabiRet::U32,
        });
    }
    // A CompiledFn holds a single Java method, so we emit `envNameAt`
    // here; `emit_java` mints the paired `envValueAt` when it spots the
    // wit_name "env-get-at". Keeping the extra method as a special-case
    // in the emitter avoids introducing a multi-Java-method IR just for
    // one WIT shape.
    Ok(CompiledFn {
        wit_name: "env-get-at".into(),
        docs: docs.to_owned(),
        cabi,
        java: JavaMethod {
            name: "envNameAt".into(),
            doc: "UTF-8 bytes of the env name at `index`.".into(),
            params: vec![JavaParam { name: "index".into(), ty: JavaType::Int }],
            ret: JavaType::ByteArray,
        },
    })
}

/// `env-lookup: func(name: string) -> option<string>` →
/// `env_lookup_len(name_ptr, name_len) -> i32` (-1 = None, ≥0 = length)
/// + `env_lookup_read(name_ptr, name_len, out_ptr, out_cap) -> u32`.
fn compile_env_lookup(docs: &str) -> CompiledFn {
    let base_params = vec![
        CabiParam { name: "name_ptr".into(), ty: CabiType::ConstU8Ptr },
        CabiParam { name: "name_len".into(), ty: CabiType::U32 },
    ];
    let mut read_params = base_params.clone_v();
    read_params.push(CabiParam { name: "out_ptr".into(), ty: CabiType::MutU8Ptr });
    read_params.push(CabiParam { name: "out_cap".into(), ty: CabiType::U32 });
    CompiledFn {
        wit_name: "env-lookup".into(),
        docs: docs.to_owned(),
        cabi: vec![
            CabiFn {
                name: "env_lookup_len".into(),
                doc: "Length in bytes of the value for `name`; -1 when the variable is unset.".into(),
                params: base_params,
                ret: CabiRet::I32,
            },
            CabiFn {
                name: "env_lookup_read".into(),
                doc: "Copies the value for `name` into `out_ptr[..out_cap]`, returns bytes written.".into(),
                params: read_params,
                ret: CabiRet::U32,
            },
        ],
        java: JavaMethod {
            name: "envLookup".into(),
            doc: format!("{docs} Returns `null` when the variable is unset."),
            params: vec![JavaParam { name: "name".into(), ty: JavaType::ByteArray }],
            ret: JavaType::ByteArray,
        },
    }
}

/// `random-get-bytes: func(len: u32) -> list<u8>` →
/// `random_get_bytes(out_ptr: *mut u8, out_len: u32)`.
fn compile_random_get_bytes(docs: &str) -> CompiledFn {
    CompiledFn {
        wit_name: "random-get-bytes".into(),
        docs: docs.to_owned(),
        cabi: vec![CabiFn {
            name: "random_get_bytes".into(),
            doc: String::new(),
            params: vec![
                CabiParam { name: "out_ptr".into(), ty: CabiType::MutU8Ptr },
                CabiParam { name: "out_len".into(), ty: CabiType::U32 },
            ],
            ret: CabiRet::Unit,
        }],
        java: JavaMethod {
            name: "randomGetBytes".into(),
            doc: docs.to_owned(),
            params: vec![JavaParam { name: "n".into(), ty: JavaType::Int }],
            ret: JavaType::ByteArray,
        },
    }
}

/// `fs-stat: func(fd: u32) -> result<fs-stat-result, host-error>` →
/// `fs_stat_at(dir: u32, path_ptr, path_len, follow_symlinks: u32,
/// out_ptr: *mut u8) -> i32` (writes the same 24 bytes as `fs_stat`).
fn compile_fs_stat_at(docs: &str) -> CompiledFn {
    CompiledFn {
        wit_name: "fs-stat-at".into(),
        docs: docs.to_owned(),
        cabi: vec![CabiFn {
            name: "fs_stat_at".into(),
            doc: "Writes the same 24-byte payload as `fs_stat`.".into(),
            params: vec![
                CabiParam { name: "dir".into(), ty: CabiType::U32 },
                CabiParam { name: "path_ptr".into(), ty: CabiType::ConstU8Ptr },
                CabiParam { name: "path_len".into(), ty: CabiType::U32 },
                CabiParam { name: "follow_symlinks".into(), ty: CabiType::U32 },
                CabiParam { name: "out_ptr".into(), ty: CabiType::MutU8Ptr },
            ],
            ret: CabiRet::I32,
        }],
        java: JavaMethod {
            name: "fsStatAt".into(),
            doc: docs.to_owned(),
            params: vec![
                JavaParam { name: "dir".into(), ty: JavaType::Int },
                JavaParam { name: "path".into(), ty: JavaType::ByteArray },
                JavaParam { name: "followSymlinks".into(), ty: JavaType::Boolean },
            ],
            ret: JavaType::FsStat,
        },
    }
}

/// `net_udp_send_to(sock, bytes_ptr, bytes_len, family, port,
/// addr_ptr, addr_len, scope_id, flow_info) -> i32` — a plain param
/// flattening of the `net-endpoint` record.  Returns bytes accepted
/// or a negative host-error.
fn compile_net_udp_send_to(docs: &str) -> CompiledFn {
    CompiledFn {
        wit_name: "net-udp-send-to".into(),
        docs: docs.to_owned(),
        cabi: vec![CabiFn {
            name: "net_udp_send_to".into(),
            doc: "Endpoint fields (family / port / addr / scope_id / flow_info) \
                 are flattened into the extern signature; see `net-endpoint`.".into(),
            params: vec![
                CabiParam { name: "sock".into(), ty: CabiType::U32 },
                CabiParam { name: "bytes_ptr".into(), ty: CabiType::ConstU8Ptr },
                CabiParam { name: "bytes_len".into(), ty: CabiType::U32 },
                CabiParam { name: "remote_family".into(), ty: CabiType::U32 },
                CabiParam { name: "remote_port".into(), ty: CabiType::U32 },
                CabiParam { name: "remote_addr_ptr".into(), ty: CabiType::ConstU8Ptr },
                CabiParam { name: "remote_addr_len".into(), ty: CabiType::U32 },
                CabiParam { name: "remote_scope_id".into(), ty: CabiType::U32 },
                CabiParam { name: "remote_flow_info".into(), ty: CabiType::U32 },
            ],
            ret: CabiRet::I32,
        }],
        java: JavaMethod {
            name: "netUdpSendTo".into(),
            doc: docs.to_owned(),
            params: vec![
                JavaParam { name: "sock".into(), ty: JavaType::Int },
                JavaParam { name: "bytes".into(), ty: JavaType::ByteArray },
                JavaParam { name: "remote".into(), ty: JavaType::NetEndpoint },
            ],
            ret: JavaType::Int,
        },
    }
}

/// `net_udp_recv_from(sock, max_len, out_buf_ptr, out_buf_cap,
/// out_ep_ptr) -> i32` — on success fills `out_buf_ptr[..bytes_recv]`
/// and writes the sender's `net-endpoint` (36 bytes) to `out_ep_ptr`,
/// returning bytes received.  Negative i32 = host-error code
/// (including `would-block` when no datagram is available).  Empty
/// datagrams surface as `0`.
fn compile_net_udp_recv_from(docs: &str) -> CompiledFn {
    CompiledFn {
        wit_name: "net-udp-recv-from".into(),
        docs: docs.to_owned(),
        cabi: vec![CabiFn {
            name: "net_udp_recv_from".into(),
            doc: "Fills `out_buf_ptr` with datagram payload and \
                 `out_ep_ptr` with a 36-byte endpoint carrier.  Returns \
                 bytes received or a negative host-error code (including \
                 would-block).".into(),
            params: vec![
                CabiParam { name: "sock".into(), ty: CabiType::U32 },
                CabiParam { name: "max_len".into(), ty: CabiType::U32 },
                CabiParam { name: "out_buf_ptr".into(), ty: CabiType::MutU8Ptr },
                CabiParam { name: "out_buf_cap".into(), ty: CabiType::U32 },
                CabiParam { name: "out_ep_ptr".into(), ty: CabiType::MutU8Ptr },
            ],
            ret: CabiRet::I32,
        }],
        java: JavaMethod {
            name: "netUdpRecvFrom".into(),
            doc: docs.to_owned(),
            params: vec![
                JavaParam { name: "sock".into(), ty: JavaType::Int },
                JavaParam { name: "maxLen".into(), ty: JavaType::Int },
            ],
            // Return is a bespoke Java carrier (bytes + endpoint) —
            // easiest is a byte[] payload; the shim also fills the
            // endpoint out_ptr from a paired call.  See the Java
            // side.  We surface it as `RecvFrom` (bespoke carrier).
            ret: JavaType::RecvFrom,
        },
    }
}

/// `net_dns_resolve_len(name_ptr, name_len) -> i32` returns the number
/// of endpoints (negative for host-error), and `net_dns_resolve_get(
/// name_ptr, name_len, index, out_ptr) -> i32` fills a 36-byte
/// endpoint at `out_ptr`.  Callers loop 0..count.
fn compile_net_dns_resolve(docs: &str) -> CompiledFn {
    let base_params = vec![
        CabiParam { name: "name_ptr".into(), ty: CabiType::ConstU8Ptr },
        CabiParam { name: "name_len".into(), ty: CabiType::U32 },
    ];
    let mut get_params = base_params.clone_v();
    get_params.push(CabiParam { name: "index".into(), ty: CabiType::U32 });
    get_params.push(CabiParam { name: "out_ptr".into(), ty: CabiType::MutU8Ptr });
    CompiledFn {
        wit_name: "net-dns-resolve".into(),
        docs: docs.to_owned(),
        cabi: vec![
            CabiFn {
                name: "net_dns_resolve_len".into(),
                doc: "Count of endpoints for `name`; negative host-error code on failure.".into(),
                params: base_params,
                ret: CabiRet::I32,
            },
            CabiFn {
                name: "net_dns_resolve_get".into(),
                doc: "Fills the 36-byte endpoint at `index` into `out_ptr`.".into(),
                params: get_params,
                ret: CabiRet::I32,
            },
        ],
        java: JavaMethod {
            name: "netDnsResolve".into(),
            doc: docs.to_owned(),
            params: vec![JavaParam { name: "name".into(), ty: JavaType::ByteArray }],
            // List<NetEndpoint> — represented as a distinct Java type
            // so the shim's dispatch can iterate it.
            ret: JavaType::NetEndpointList,
        },
    }
}

/// `net_*_addr(sock: u32, out_ptr: *mut u8) -> i32` — writes a
/// fixed 36-byte payload: `u32 family | u32 port | u32 addr_len |
/// 16-byte addr | u32 scope_id | u32 flow_info`.  The 16-byte addr
/// slot is sized for IPv6; IPv4 uses the first 4 bytes and reports
/// `addr_len = 4`.
fn compile_net_endpoint_return(name: &str, docs: &str) -> CompiledFn {
    let rust_name = kebab_to_snake(name);
    let java_name = kebab_to_camel(name);
    CompiledFn {
        wit_name: name.to_string(),
        docs: docs.to_owned(),
        cabi: vec![CabiFn {
            name: rust_name,
            doc: "Writes 36 bytes little-endian to `out_ptr` on success: \
                 u32 family, u32 port, u32 addr_len, 16-byte addr, u32 scope_id, \
                 u32 flow_info. Returns 0 or a negative host-error code.".into(),
            params: vec![
                CabiParam { name: "sock".into(), ty: CabiType::U32 },
                CabiParam { name: "out_ptr".into(), ty: CabiType::MutU8Ptr },
            ],
            ret: CabiRet::I32,
        }],
        java: JavaMethod {
            name: java_name,
            doc: docs.to_owned(),
            params: vec![JavaParam { name: "sock".into(), ty: JavaType::Int }],
            ret: JavaType::NetEndpoint,
        },
    }
}

/// `fs_stat(fd: u32, out_ptr: *mut u8) -> i32` (writes 24 bytes).
fn compile_fs_stat(docs: &str) -> CompiledFn {
    CompiledFn {
        wit_name: "fs-stat".into(),
        docs: docs.to_owned(),
        cabi: vec![CabiFn {
            name: "fs_stat".into(),
            doc: "Writes a 24-byte payload: `u32 kind_tag | u32 pad | u64 size | u64 mtime_ns`.".into(),
            params: vec![
                CabiParam { name: "fd".into(), ty: CabiType::U32 },
                CabiParam { name: "out_ptr".into(), ty: CabiType::MutU8Ptr },
            ],
            ret: CabiRet::I32,
        }],
        java: JavaMethod {
            name: "fsStat".into(),
            doc: docs.to_owned(),
            params: vec![JavaParam { name: "fd".into(), ty: JavaType::Int }],
            ret: JavaType::FsStat,
        },
    }
}

// -------------------------------------------------------------------
// Parameter lowering.
// -------------------------------------------------------------------

/// Lower a WIT parameter list to `(cabi_params, java_params,
/// saw_string_param)`. `saw_string_param` is used by the caller to
/// forbid the ambiguous "string in *and* string out" combination.
fn lower_params(
    params: &[Param],
    resolve: &Resolve,
) -> Result<(Vec<CabiParam>, Vec<JavaParam>, bool)> {
    let mut cabi = Vec::with_capacity(params.len());
    let mut java = Vec::with_capacity(params.len());
    let mut saw_string = false;
    for p in params {
        let name = &p.name;
        let ty = &p.ty;
        let base = kebab_to_snake(name);
        let jbase = kebab_to_camel(name);
        match ty {
            Type::U32 | Type::S32 => {
                cabi.push(CabiParam { name: base.clone(), ty: CabiType::U32 });
                java.push(JavaParam { name: jbase, ty: JavaType::Int });
            }
            Type::Bool => {
                // Wire as u32: 0 = false, non-zero = true. Matches how
                // the WIT canonical ABI lowers `bool` in flat form.
                cabi.push(CabiParam { name: base.clone(), ty: CabiType::U32 });
                java.push(JavaParam { name: jbase, ty: JavaType::Boolean });
            }
            Type::U64 | Type::S64 => {
                cabi.push(CabiParam { name: base.clone(), ty: CabiType::U64 });
                java.push(JavaParam { name: jbase, ty: JavaType::Long });
            }
            Type::String => {
                cabi.push(CabiParam {
                    name: format!("{base}_ptr"),
                    ty: CabiType::ConstU8Ptr,
                });
                cabi.push(CabiParam {
                    name: format!("{base}_len"),
                    ty: CabiType::U32,
                });
                java.push(JavaParam { name: jbase, ty: JavaType::ByteArray });
                saw_string = true;
            }
            Type::Id(id) if is_list_of_u8(&Type::Id(*id), resolve) => {
                cabi.push(CabiParam {
                    name: format!("{base}_ptr"),
                    ty: CabiType::ConstU8Ptr,
                });
                cabi.push(CabiParam {
                    name: format!("{base}_len"),
                    ty: CabiType::U32,
                });
                java.push(JavaParam { name: jbase, ty: JavaType::ByteArray });
            }
            other => bail!("unsupported parameter type for `{name}`: {other:?}"),
        }
    }
    Ok((cabi, java, saw_string))
}

// -------------------------------------------------------------------
// Helpers on WIT types.
// -------------------------------------------------------------------

fn single_result(result: &Option<Type>) -> Result<Option<Type>> {
    Ok(*result)
}

fn scalar_cabi_ret(ty: &Type) -> Option<CabiRet> {
    match ty {
        Type::U32 | Type::S32 => Some(CabiRet::U32),
        Type::U64 | Type::S64 => Some(CabiRet::U64),
        _ => None,
    }
}

fn scalar_java_ret(ty: &Type) -> Option<JavaType> {
    match ty {
        Type::U32 | Type::S32 => Some(JavaType::Int),
        Type::U64 | Type::S64 => Some(JavaType::Long),
        _ => None,
    }
}

fn is_list_of_u8(ty: &Type, resolve: &Resolve) -> bool {
    let Type::Id(id) = ty else { return false };
    matches!(&resolve.types[*id].kind, TypeDefKind::List(Type::U8))
}

fn is_option_of_u32(ty: &Type, resolve: &Resolve) -> bool {
    let Type::Id(id) = ty else { return false };
    matches!(&resolve.types[*id].kind, TypeDefKind::Option(Type::U32))
}

fn as_result(ty: &Type, resolve: &Resolve) -> Option<Result_> {
    let Type::Id(id) = ty else { return None };
    if let TypeDefKind::Result(r) = &resolve.types[*id].kind {
        Some(r.clone())
    } else {
        None
    }
}

fn as_tuple(ty: &Type, resolve: &Resolve) -> Option<Tuple> {
    let Type::Id(id) = ty else { return None };
    if let TypeDefKind::Tuple(t) = &resolve.types[*id].kind {
        Some(t.clone())
    } else {
        None
    }
}

#[allow(dead_code)]
fn resolve_typedef_kind(id: TypeId, resolve: &Resolve) -> &TypeDefKind {
    &resolve.types[id].kind
}

// -------------------------------------------------------------------
// Emit: intermediate representation → Rust source.
// -------------------------------------------------------------------

fn emit_rust(compiled: &[CompiledFn]) -> String {
    let mut out = String::new();
    // Header banner + module doc.
    out.push_str("//! ");
    out.push_str(GEN_BANNER);
    out.push_str("\n//!\n");
    out.push_str("//! One-for-one lowering of `wasip2:host/primitives` (see\n");
    out.push_str("//! `wit/host-primitives.wit`) into a scalar C ABI suitable for a\n");
    out.push_str("//! core-Wasm `env`-style import module. String and byte-list values\n");
    out.push_str("//! are exchanged via `(len, read)` pairs; the guest calls `_len` to\n");
    out.push_str("//! size a buffer and then `_read` to fill it.\n//!\n");
    out.push_str("//! Every entry lives in the Wasm import module named `wasip2_host`.\n");
    out.push_str("//!\n//! # Safety\n//!\n");
    out.push_str("//! Every extern is `unsafe`. Callers must uphold:\n");
    out.push_str("//! - buffer pointers span at least `len` readable/writable bytes;\n");
    out.push_str("//! - descriptors and preopens were previously produced by the host.\n\n");

    // Generated code doesn't have to be pretty — silence pedantic
    // clippy for the whole file rather than annotating each item.
    out.push_str("// Generated code opts out of pedantic clippy: the whole file is a\n");
    out.push_str("// mechanical projection of the WIT and does not benefit from stylistic\n");
    out.push_str("// tweaks that would drift from what the generator emits.\n");
    out.push_str("#![allow(clippy::pedantic)]\n\n");

    // Wasm-side extern block.
    out.push_str("// -----------------------------------------------------------------------------\n");
    out.push_str("// wasm target: real imports.\n");
    out.push_str("// -----------------------------------------------------------------------------\n\n");
    out.push_str("#[cfg(target_family = \"wasm\")]\n");
    out.push_str("#[allow(missing_docs)]\n");
    writeln!(out, "#[link(wasm_import_module = \"{HOST_MODULE}\")]").ok();
    out.push_str("extern \"C\" {\n");
    for cf in compiled {
        for f in &cf.cabi {
            emit_rust_extern(&mut out, cf, f);
        }
    }
    out.push_str("}\n\n");

    // Non-wasm stubs.
    out.push_str("// -----------------------------------------------------------------------------\n");
    out.push_str("// non-wasm targets: `unimplemented!` stubs so `cargo check` / clippy still work.\n");
    out.push_str("// -----------------------------------------------------------------------------\n\n");
    out.push_str("#[cfg(not(target_family = \"wasm\"))]\n");
    out.push_str("mod stubs {\n");
    out.push_str("    #![allow(clippy::missing_safety_doc)]\n");
    out.push_str("    #![allow(unused_variables)]\n");
    out.push_str("    #![allow(missing_docs)]\n\n");
    for cf in compiled {
        for f in &cf.cabi {
            emit_rust_stub(&mut out, f);
        }
    }
    out.push_str("}\n\n");
    out.push_str("#[cfg(not(target_family = \"wasm\"))]\n");
    out.push_str("pub use stubs::*;\n");

    out
}

fn emit_rust_extern(out: &mut String, cf: &CompiledFn, f: &CabiFn) {
    // Source WIT function tag + optional per-cabi-fn doc.
    if !cf.docs.is_empty() {
        for line in cf.docs.lines() {
            let trimmed = line.trim_end();
            writeln!(out, "    /// {trimmed}").ok();
        }
    }
    writeln!(out, "    /// (from WIT `{}`)", cf.wit_name).ok();
    if !f.doc.is_empty() {
        writeln!(out, "    /// {}", f.doc).ok();
    }
    let params = f
        .params
        .iter()
        .map(|p| format!("{}: {}", p.name, cabi_ty_to_rust(&p.ty)))
        .collect::<Vec<_>>()
        .join(", ");
    let ret = cabi_ret_to_rust(&f.ret);
    writeln!(out, "    pub fn {}({}){};", f.name, params, ret).ok();
    out.push('\n');
}

fn emit_rust_stub(out: &mut String, f: &CabiFn) {
    let params = f
        .params
        .iter()
        .map(|p| format!("{}: {}", p.name, cabi_ty_to_rust(&p.ty)))
        .collect::<Vec<_>>()
        .join(", ");
    let ret = cabi_ret_to_rust(&f.ret);
    writeln!(
        out,
        "    pub unsafe extern \"C\" fn {}({}){} {{",
        f.name, params, ret
    )
    .ok();
    writeln!(
        out,
        "        unimplemented!(concat!(stringify!({}), \" is only defined on wasm targets\"))",
        f.name
    )
    .ok();
    writeln!(out, "    }}").ok();
    out.push('\n');
}

fn cabi_ty_to_rust(t: &CabiType) -> &'static str {
    match t {
        CabiType::U32 => "u32",
        CabiType::U64 => "u64",
        CabiType::ConstU8Ptr => "*const u8",
        CabiType::MutU8Ptr => "*mut u8",
    }
}

fn cabi_ret_to_rust(r: &CabiRet) -> &'static str {
    match r {
        CabiRet::Unit => "",
        CabiRet::U32 => " -> u32",
        CabiRet::U64 => " -> u64",
        CabiRet::I32 => " -> i32",
        CabiRet::I64 => " -> i64",
        CabiRet::NoReturn => " -> !",
    }
}

// -------------------------------------------------------------------
// Emit: intermediate representation → Java source.
// -------------------------------------------------------------------

fn emit_java(compiled: &[CompiledFn]) -> String {
    let mut out = String::new();
    out.push_str("// ");
    out.push_str(GEN_BANNER);
    out.push_str("\npackage run.tegmentum.wasip2.endive.generated;\n\n");
    out.push_str("/**\n");
    out.push_str(" * Java projection of the {@code wasip2:host/primitives} interface\n");
    out.push_str(" * (see {@code wit/host-primitives.wit}).\n");
    out.push_str(" *\n");
    out.push_str(" * <p>Generated by {@code tools/host-primitives-codegen}; do not edit\n");
    out.push_str(" * by hand. Regenerate via {@code just codegen}.</p>\n");
    out.push_str(" *\n");
    out.push_str(" * <p>Byte-shape values (WIT {@code string} / {@code list<u8>}) cross\n");
    out.push_str(" * the boundary as {@code byte[]}. Fallible operations follow the\n");
    out.push_str(" * conventions documented per method: negative {@code int} for\n");
    out.push_str(" * error, or {@code null} to signal failure for object-shaped\n");
    out.push_str(" * returns.</p>\n");
    out.push_str(" */\n");
    out.push_str("public interface HostPrimitivesInterface {\n\n");

    for cf in compiled {
        emit_java_method(&mut out, cf);
        // For env-get-at, emit the value-side companion by cloning
        // the entry with the name changed.
        if cf.wit_name == "env-get-at" {
            emit_java_method(
                &mut out,
                &CompiledFn {
                    wit_name: cf.wit_name.clone(),
                    docs: cf.docs.clone(),
                    cabi: Vec::new(),
                    java: JavaMethod {
                        name: "envValueAt".into(),
                        doc: "UTF-8 bytes of the env value at `index`.".into(),
                        params: vec![JavaParam {
                            name: "index".into(),
                            ty: JavaType::Int,
                        }],
                        ret: JavaType::ByteArray,
                    },
                },
            );
        }
    }

    // Nested enum + FsStat carrier. Same shape as the pre-existing
    // HostPrimitives.java so the Endive shim keeps compiling.
    out.push_str("    /** File-kind discriminator. Matches the ordinal encoding used by the guest. */\n");
    out.push_str("    enum FsKind {\n");
    out.push_str("        REGULAR_FILE,\n");
    out.push_str("        DIRECTORY,\n");
    out.push_str("        SYMLINK,\n");
    out.push_str("        OTHER,\n");
    out.push_str("    }\n\n");
    out.push_str("    /** File metadata carrier returned by {@link #fsStat(int)}. */\n");
    out.push_str("    final class FsStat {\n");
    out.push_str("        private final FsKind kind;\n");
    out.push_str("        private final long sizeBytes;\n");
    out.push_str("        private final long mtimeNs;\n\n");
    out.push_str("        public FsStat(FsKind kind, long sizeBytes, long mtimeNs) {\n");
    out.push_str("            this.kind = kind;\n");
    out.push_str("            this.sizeBytes = sizeBytes;\n");
    out.push_str("            this.mtimeNs = mtimeNs;\n");
    out.push_str("        }\n\n");
    out.push_str("        public FsKind kind() { return kind; }\n");
    out.push_str("        public long sizeBytes() { return sizeBytes; }\n");
    out.push_str("        public long mtimeNs() { return mtimeNs; }\n");
    out.push_str("    }\n");

    // NetEndpoint carrier — returned from net-tcp-local-addr /
    // net-tcp-remote-addr / net-udp-local-addr / net-udp-remote-addr.
    out.push_str("\n    /** Address carrier for the net-*-addr primitives. */\n");
    out.push_str("    final class NetEndpoint {\n");
    out.push_str("        private final int family;\n");
    out.push_str("        private final int port;\n");
    out.push_str("        private final byte[] addr;\n");
    out.push_str("        private final int scopeId;\n");
    out.push_str("        private final int flowInfo;\n\n");
    out.push_str("        public NetEndpoint(int family, int port, byte[] addr, int scopeId, int flowInfo) {\n");
    out.push_str("            this.family = family;\n");
    out.push_str("            this.port = port;\n");
    out.push_str("            this.addr = addr;\n");
    out.push_str("            this.scopeId = scopeId;\n");
    out.push_str("            this.flowInfo = flowInfo;\n");
    out.push_str("        }\n\n");
    out.push_str("        public int family() { return family; }\n");
    out.push_str("        public int port() { return port; }\n");
    out.push_str("        public byte[] addr() { return addr; }\n");
    out.push_str("        public int scopeId() { return scopeId; }\n");
    out.push_str("        public int flowInfo() { return flowInfo; }\n");
    out.push_str("    }\n");

    // RecvFrom carrier — returned from net-udp-recv-from.
    out.push_str("\n    /** Datagram + sender endpoint carrier for netUdpRecvFrom. */\n");
    out.push_str("    final class RecvFrom {\n");
    out.push_str("        private final byte[] bytes;\n");
    out.push_str("        private final NetEndpoint from;\n\n");
    out.push_str("        public RecvFrom(byte[] bytes, NetEndpoint from) {\n");
    out.push_str("            this.bytes = bytes;\n");
    out.push_str("            this.from = from;\n");
    out.push_str("        }\n\n");
    out.push_str("        public byte[] bytes() { return bytes; }\n");
    out.push_str("        public NetEndpoint from() { return from; }\n");
    out.push_str("    }\n");

    out.push_str("}\n");
    out
}

fn emit_java_method(out: &mut String, cf: &CompiledFn) {
    let doc = if cf.java.doc.is_empty() {
        cf.docs.as_str()
    } else {
        cf.java.doc.as_str()
    };
    if !doc.is_empty() {
        out.push_str("    /**\n");
        for line in doc.lines() {
            let l = line.trim_end();
            if l.is_empty() {
                out.push_str("     *\n");
            } else {
                writeln!(out, "     * {l}").ok();
            }
        }
        out.push_str("     */\n");
    }
    let params = cf
        .java
        .params
        .iter()
        .map(|p| format!("{} {}", java_ty(&p.ty), p.name))
        .collect::<Vec<_>>()
        .join(", ");
    let ret = java_ty(&cf.java.ret);
    writeln!(out, "    {ret} {}({params});", cf.java.name).ok();
    out.push('\n');
}

fn java_ty(t: &JavaType) -> &'static str {
    match t {
        JavaType::Void => "void",
        JavaType::Int => "int",
        JavaType::Long => "long",
        JavaType::ByteArray => "byte[]",
        JavaType::Boolean => "boolean",
        JavaType::FsStat => "FsStat",
        JavaType::NetEndpoint => "NetEndpoint",
        JavaType::RecvFrom => "RecvFrom",
        JavaType::NetEndpointList => "NetEndpoint[]",
    }
}

// -------------------------------------------------------------------
// Case conversion.
// -------------------------------------------------------------------

fn kebab_to_snake(s: &str) -> String {
    s.replace('-', "_")
}

fn kebab_to_camel(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut upper_next = false;
    for (i, c) in s.chars().enumerate() {
        if c == '-' {
            upper_next = true;
            continue;
        }
        if i == 0 {
            out.push(c.to_ascii_lowercase());
        } else if upper_next {
            out.push(c.to_ascii_uppercase());
            upper_next = false;
        } else {
            out.push(c);
        }
    }
    out
}

/// Extract the meaningful body of a WIT doc comment. WIT attaches the
/// entire run of `///` / `//`-prefixed lines preceding an item, which
/// often includes ASCII banner rows (`--------`) and section headers
/// that decorate the source but read as noise in generated code. Strip
/// those, plus any leading / trailing blank lines, so both the Rust
/// rustdoc and the Java javadoc are readable.
fn docs_of(contents: Option<&String>) -> String {
    let raw = contents.map_or("", String::as_str);
    let mut kept: Vec<&str> = raw
        .lines()
        .map(str::trim_end)
        .filter(|line| {
            let stripped = line.trim();
            // Drop pure banner rows ("-------" or "---- foo ----").
            !stripped.chars().all(|c| c == '-') || stripped.is_empty()
        })
        .collect();
    // Trim leading / trailing blank lines.
    while kept.first().is_some_and(|l| l.trim().is_empty()) {
        kept.remove(0);
    }
    while kept.last().is_some_and(|l| l.trim().is_empty()) {
        kept.pop();
    }
    kept.join("\n")
}

// -------------------------------------------------------------------
// Filesystem helper.
// -------------------------------------------------------------------

fn write_if_changed(path: &Path, contents: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let existing = std::fs::read_to_string(path).ok();
    if existing.as_deref() == Some(contents) {
        return Ok(());
    }
    let tmp: PathBuf = path.with_extension("tmp.write");
    std::fs::write(&tmp, contents)
        .with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path)
        .with_context(|| format!("renaming into {}", path.display()))?;
    Ok(())
}

// -------------------------------------------------------------------
// Small trait to make `Vec<CabiParam>::clone_v()` explicit — CabiParam
// is deliberately not Clone-derived so a slip doesn't accidentally
// clone a huge structure.
// -------------------------------------------------------------------

trait CloneVec {
    fn clone_v(&self) -> Self;
}

impl CloneVec for Vec<CabiParam> {
    fn clone_v(&self) -> Self {
        self.iter()
            .map(|p| CabiParam {
                name: p.name.clone(),
                ty: match p.ty {
                    CabiType::U32 => CabiType::U32,
                    CabiType::U64 => CabiType::U64,
                    CabiType::ConstU8Ptr => CabiType::ConstU8Ptr,
                    CabiType::MutU8Ptr => CabiType::MutU8Ptr,
                },
            })
            .collect()
    }
}
