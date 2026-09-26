//! Phase 4.6 verification: drive `tegmentum:key-backend.key.sign`
//! through the full Layer-3 stack (pkcs11-bridge + pkcs11-provider +
//! softhsm2.component) and verify the returned signature against the
//! returned SPKI using openssl-rs.
//!
//! Usage:
//!
//!   bash harness/run.sh
//!
//! Or directly:
//!
//!   cargo run --release -- \
//!     /tmp/full-pkcs11-stack.wasm \
//!     harness/softhsm2-wasi.conf \
//!     pkcs11:slot-id=0\;object=demo\;pin-value=1234
//!
//! Expects SoftHSM has been initialized via
//! `~/git/softhsm-wasm/scripts/softhsm-setup.sh` (which creates the
//! token directory + writes the demo key).
//!
//! ADR-0029 Slice 2b migrated: no direct wasmtime dep. Runtime
//! injection via `wasmos_runtime_wasmtime_v48::SyncRuntime` (sync-facade
//! feature); guest calls via `SyncInstance::call_export` returning
//! `Vec<Value>` that this harness lifts manually.

use anyhow::{anyhow, bail, Context, Result};
use std::path::PathBuf;
use std::sync::Arc;

use wasmos_runtime_api::{
    host_iface, ComponentSource, ExecutionContext, HostCallContext, HostImports, HostResourceType,
    Preopen, Resource, RuntimeConfig, RuntimeResult, Value, WasiEnvironment,
};
use wasmos_runtime_wasmtime_v48::SyncRuntime;

// ─── HostPin stub (satisfies `pkcs11:util/util` import) ──────────
//
// The composed pkcs11-bridge component imports `pkcs11:util/util`
// because the underlying pkcs11-wit types reference `pin-provider`.
// The harness always uses inline PINs from the URI, so
// `request-secret` / `clear` / `[drop]` are never actually invoked
// at runtime — but the interface MUST be registered or instantiate
// fails.

/// Resource marker for `pkcs11:util/util.pin-provider`. Never
/// constructed at runtime — the WIT has no constructor — but the
/// type has to exist so the `Resource<HostPinResource>` argument
/// on the trait methods below has a concrete parameter.
#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "pkcs11:util/util", name = "pin-provider")]
pub struct HostPinResource;

/// Host-side implementation. Unit struct because no state is kept.
pub struct HostPinHost;

impl HostPinHost {
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync("pkcs11:util/util", self)
    }
}

#[host_iface(sync)]
impl HostPinHost {
    #[method("[method]pin-provider.request-secret")]
    fn request_secret(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _this: Resource<HostPinResource>,
        _label: Option<String>,
        _attempts_remaining: Option<u8>,
    ) -> RuntimeResult<Vec<u8>> {
        Ok(Vec::new())
    }

    #[method("[method]pin-provider.clear")]
    fn clear(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _this: Resource<HostPinResource>,
    ) -> RuntimeResult<()> {
        Ok(())
    }

    #[method("[drop]pin-provider")]
    fn drop_(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _this: Resource<HostPinResource>,
    ) -> RuntimeResult<()> {
        Ok(())
    }
}

// ─── Guest-export interface identity ─────────────────────────────

const KEY_BACKEND_IFACE: &str = "tegmentum:key-backend/key-backend@0.1.0";

// ─── Value tree helpers ──────────────────────────────────────────

/// Lift `list<u8>` returned from the guest, whether the adapter
/// canonicalised it to `Value::Bytes` or handed back the underlying
/// `Value::List(Vec<Value::U8>)` shape.
fn lift_bytes(v: &Value) -> Result<Vec<u8>> {
    match v {
        Value::Bytes(b) => Ok(b.to_vec()),
        Value::List(xs) => xs
            .iter()
            .map(|x| match x {
                Value::U8(b) => Ok(*b),
                other => Err(anyhow!("expected u8 in list, got {}", other.kind())),
            })
            .collect(),
        other => Err(anyhow!("expected list<u8>, got {}", other.kind())),
    }
}

/// Lift `result<list<u8>, backend-error>` — the shape returned by
/// `key.public-key-info` and `key.sign`.
fn lift_result_bytes_or_backend_error(v: &Value, ctx: &str) -> Result<Vec<u8>> {
    let Value::Result(r) = v else {
        bail!("{ctx}: expected result, got {}", v.kind());
    };
    match r {
        Ok(Some(inner)) => lift_bytes(inner).with_context(|| format!("{ctx}: lift Ok payload")),
        Ok(None) => bail!("{ctx}: expected Ok(list<u8>), got Ok(_)"),
        Err(Some(inner)) => {
            let Value::Variant {
                discriminant,
                payload,
            } = inner.as_ref()
            else {
                bail!("{ctx}: expected variant in Err, got {}", inner.kind());
            };
            let msg = match payload.as_deref() {
                Some(Value::String(s)) => s.clone(),
                Some(other) => format!("<non-string payload: {}>", other.kind()),
                None => "<no payload>".to_string(),
            };
            bail!("{ctx}: backend-error::{discriminant}({msg})");
        }
        Err(None) => bail!("{ctx}: expected Err(backend-error), got Err(_)"),
    }
}

/// Lift the `key-algorithm` variant to a short label the harness
/// uses to decide which signature mechanism to try.
fn lift_key_algorithm(v: &Value) -> Result<KeyAlgorithm> {
    let Value::Variant { discriminant, .. } = v else {
        bail!("expected variant for key-algorithm, got {}", v.kind());
    };
    match discriminant.as_str() {
        "rsa" => Ok(KeyAlgorithm::Rsa),
        "ec" => Ok(KeyAlgorithm::Ec),
        "ed25519" => Ok(KeyAlgorithm::Ed25519),
        "ed448" | "x25519" | "x448" => {
            bail!("unsupported algorithm for this harness: {discriminant}")
        }
        other => bail!("unknown key-algorithm case: {other}"),
    }
}

#[derive(Debug, Clone, Copy)]
enum KeyAlgorithm {
    Rsa,
    Ec,
    Ed25519,
}

/// Build the `signature-mechanism` variant for a given base algorithm.
/// RSA/EC use SHA-256; Ed25519 uses pure EdDSA (no digest arg).
fn build_mech(algo: KeyAlgorithm) -> Value {
    match algo {
        KeyAlgorithm::Rsa => Value::Variant {
            discriminant: "rsa-pkcs1".to_string(),
            payload: Some(Box::new(Value::Enum("sha256".to_string()))),
        },
        KeyAlgorithm::Ec => Value::Variant {
            discriminant: "ecdsa".to_string(),
            payload: Some(Box::new(Value::Enum("sha256".to_string()))),
        },
        KeyAlgorithm::Ed25519 => Value::Variant {
            discriminant: "eddsa".to_string(),
            payload: None,
        },
    }
}

// ─── main ────────────────────────────────────────────────────────

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let component_path = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp/full-pkcs11-stack.wasm"));
    let conf_path = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("harness/softhsm2-wasi.conf"));
    let uri = args
        .next()
        .unwrap_or_else(|| "pkcs11:slot-id=0;object=demo-rsa;pin-value=1234".to_string());

    // Set up the WASI directory layout softhsm2 expects: /config/
    // (read-only conf) and /data/tokens/ (read-write token storage).
    // TOKENS_DIR env var lets the caller point at a persistent tokens
    // dir shared with a bootstrap process (e.g. softhsm-wasm's
    // keystore-pkcs11 harness). Default is a per-PID temp dir.
    let (cfg_dir, data_dir) = if let Ok(dir) = std::env::var("TOKENS_DIR") {
        let base = PathBuf::from(dir);
        (base.join("config"), base.join("data"))
    } else {
        let run =
            std::env::temp_dir().join(format!("pkcs11-bridge-harness-{}", std::process::id()));
        (run.join("config"), run.join("data"))
    };
    std::fs::create_dir_all(&cfg_dir)?;
    std::fs::create_dir_all(data_dir.join("tokens"))?;
    let conf = std::fs::read(&conf_path)
        .with_context(|| format!("reading softhsm conf at {}", conf_path.display()))?;
    std::fs::write(cfg_dir.join("softhsm2-wasi.conf"), conf)?;

    let component_bytes = std::fs::read(&component_path)
        .with_context(|| format!("reading component at {}", component_path.display()))?;

    let runtime = SyncRuntime::new(RuntimeConfig::default())
        .map_err(|e| anyhow!("initialising wasmos-runtime-wasmtime-v48: {e}"))?;
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: component_bytes.into(),
                name: Some("pkcs11-bridge-harness".into()),
            },
            Default::default(),
        )
        .map_err(|e| anyhow!("compile: {e}"))?;

    // WASI env with preopens matching the original harness.
    let (env, stderr_buf) = WasiEnvironment::sandboxed()
        .with_env("SOFTHSM2_CONF", "/config/softhsm2-wasi.conf")
        .with_preopen(Preopen::read_only(&cfg_dir, "/config"))
        .with_preopen(Preopen::read_write(&data_dir, "/data"))
        .with_stderr_capture();

    let imports = HostPinHost.install_on(HostImports::new());

    let mut instance = runtime
        .instantiate(
            &component,
            ExecutionContext::new()
                .with_wasi(env)
                .with_host_imports(imports),
        )
        .map_err(|e| anyhow!("instantiate: {e}"))?;

    let mut run_smoke = || -> Result<()> {
        println!("[1] key.new({uri:?})");
        let mut results = instance
            .call_export(
                &format!("{KEY_BACKEND_IFACE}#[constructor]key"),
                &[Value::String(uri.clone())],
            )
            .map_err(|e| anyhow!("key.new: {e}"))?;
        let key_handle = results
            .pop()
            .ok_or_else(|| anyhow!("key.new: expected 1 return, got 0"))?;
        if !matches!(key_handle, Value::Resource { .. }) {
            bail!("key.new: expected resource, got {}", key_handle.kind());
        }

        println!("[2] key.algorithm()");
        let results = instance
            .call_export(
                &format!("{KEY_BACKEND_IFACE}#[method]key.algorithm"),
                &[key_handle.clone()],
            )
            .map_err(|e| anyhow!("key.algorithm: {e}"))?;
        let algo_value = results
            .first()
            .ok_or_else(|| anyhow!("key.algorithm: expected 1 return, got 0"))?;
        let algo = lift_key_algorithm(algo_value)?;
        println!("    algorithm = {algo:?}");

        println!("[3] key.public-key-info()");
        let results = instance
            .call_export(
                &format!("{KEY_BACKEND_IFACE}#[method]key.public-key-info"),
                &[key_handle.clone()],
            )
            .map_err(|e| anyhow!("key.public-key-info: {e}"))?;
        let spki = lift_result_bytes_or_backend_error(&results[0], "key.public-key-info")?;
        println!("    SPKI = {} bytes", spki.len());

        println!("[4] key.sign(message, {algo:?}-appropriate mechanism)");
        let message = b"phase-4 pkcs11-bridge end-to-end smoke".to_vec();
        let mech = build_mech(algo);
        let results = instance
            .call_export(
                &format!("{KEY_BACKEND_IFACE}#[method]key.sign"),
                &[
                    key_handle.clone(),
                    Value::Bytes(message.clone().into()),
                    mech,
                ],
            )
            .map_err(|e| anyhow!("key.sign: {e}"))?;
        let signature = lift_result_bytes_or_backend_error(&results[0], "key.sign")?;
        println!("    signature = {} bytes", signature.len());

        println!("[5] verify against the returned SPKI");
        match algo {
            KeyAlgorithm::Rsa | KeyAlgorithm::Ec => {
                let pubkey = openssl::pkey::PKey::public_key_from_der(&spki)
                    .context("SPKI parse")?;
                let mut verifier = openssl::sign::Verifier::new(
                    openssl::hash::MessageDigest::sha256(),
                    &pubkey,
                )
                .context("verifier")?;
                verifier.update(&message)?;
                let ok = verifier.verify(&signature).context("verify")?;
                if !ok {
                    bail!(
                        "signature did NOT verify under the returned SPKI -- \
                         pkcs11-bridge mech mapping or SPKI assembly is wrong"
                    );
                }
            }
            KeyAlgorithm::Ed25519 => {
                // SPKI wraps the 32-byte raw key in an AlgorithmIdentifier +
                // BIT STRING; the last 32 bytes of DER are the raw key.
                if spki.len() < 32 {
                    bail!("SPKI too short for ed25519: {} bytes", spki.len());
                }
                let raw: [u8; 32] = spki[spki.len() - 32..]
                    .try_into()
                    .context("SPKI tail to 32-byte ed25519 key")?;
                let vk = ed25519_dalek::VerifyingKey::from_bytes(&raw)
                    .context("ed25519 verifying-key from raw")?;
                let sig_bytes: [u8; 64] = signature
                    .as_slice()
                    .try_into()
                    .context("64-byte ed25519 signature")?;
                let sig = ed25519_dalek::Signature::from_bytes(&sig_bytes);
                use ed25519_dalek::Verifier;
                vk.verify(&message, &sig).context("ed25519 verify")?;
            }
        }
        println!("\nOK -- pkcs11-bridge signed via SoftHSM in-sandbox; signature verifies natively.");
        Ok(())
    };

    let result = run_smoke();

    let logs = drain_stderr(&stderr_buf);
    if !logs.is_empty() {
        eprintln!("\n--- guest stderr ---");
        eprint!("{}", String::from_utf8_lossy(&logs));
        eprintln!("--- end guest stderr ---");
    }
    result
}

fn drain_stderr(buf: &Arc<std::sync::Mutex<Vec<u8>>>) -> Vec<u8> {
    let mut g = buf.lock().expect("stderr capture mutex poisoned");
    std::mem::take(&mut *g)
}
