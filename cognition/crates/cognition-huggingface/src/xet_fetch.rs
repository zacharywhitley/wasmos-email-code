//! Xet-aware HF fetch — replaces the earlier `curl` shell-out.
//!
//! HF's `/resolve/<rev>/<path>` endpoint transparently reconstructs
//! LFS + Xet blobs server-side, so a plain HTTP GET already fetches
//! the actual bytes.  What xet-wasm's `HuggingfaceOrigin` adds over
//! `curl -L --fail`:
//!
//!   1. `HfTokenAuth::from_env` — automatic `Authorization: Bearer
//!      $HF_TOKEN` when the env var is set (needed for private
//!      repos + gated models).
//!   2. Rust-native error propagation — no shell exit-code hunt.
//!   3. Typed `SourceRef::Huggingface(HfSource { repository, revision,
//!      path, repo_type })` API — no manual URL construction.
//!   4. Clean upgrade path when client-side Xet reconstruction
//!      (`HuggingfaceOrigin::with_xet_reconstruction`) lands as a
//!      workspace default — the same call site benefits without
//!      changes here.
//!
//! Kept as a plain sync entry point (`fetch_all_blocking`) so the
//! CLI stays a normal `fn main() -> ExitCode` — the async runtime
//! lives inside `fetch_all_blocking`, not spread across every
//! command.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cognition_manifest::{HfRepoType, HfSource, SourceRef};
use cognition_xet::auth::{Auth, HfTokenAuth};
use cognition_xet::{HttpOrigin, HuggingfaceOrigin, Origin, XetReconstruction};
use cognition_xet_cas::XetCasClient;
use futures_util::StreamExt;

use crate::plan::FetchCommand;

/// Env variable that disables client-side Xet CAS
/// reconstruction.  Set to any non-empty value to force every
/// fetch through HF's `/resolve` endpoint (server-side
/// reconstruction), matching the pre-`xet-cas` behavior.
///
/// Useful when: the caller's network can't reach the Xet CAS
/// endpoints (corp firewall), the fetched artifact isn't in
/// fact Xet-backed and CAS overhead is measurable, or a bench
/// wants apples-to-apples with the earlier session's numbers.
const DISABLE_XET_CAS_ENV: &str = "COGNITION_HF_DISABLE_XET_CAS";

/// One realized fetch — same shape as [`FetchCommand`] but with an
/// [`HfSource`] instead of a raw URL, so the caller can hand it to
/// `HuggingfaceOrigin::fetch` directly.
///
/// Constructing this from a [`FetchCommand`] is done in
/// [`realize_fetches`] — the URL parser splits `/resolve/<rev>/<path>`
/// back into the pieces `HfSource` wants.
pub struct HfFetch {
    pub source: HfSource,
    pub local_path: PathBuf,
    /// Kept for the `eprintln!` progress line — the caller wants to
    /// see the original URL, not the internal HfSource shape.
    pub display_url: String,
}

/// Turn each [`FetchCommand`] emitted by [`crate::ImportPlan::to_fetch_commands`]
/// into an [`HfFetch`].  Errors if any URL doesn't parse as an HF
/// resolve URL — the plan is expected to emit only HF URLs, so
/// falling back to a plain HTTP fetch would mask a routing bug.
pub fn realize_fetches(fetches: &[FetchCommand]) -> Result<Vec<HfFetch>, String> {
    fetches
        .iter()
        .map(|f| {
            let source = parse_hf_resolve_url(&f.url)
                .ok_or_else(|| format!("not an HF resolve URL: {}", f.url))?;
            Ok(HfFetch {
                source,
                local_path: PathBuf::from(&f.local_path),
                display_url: f.url.clone(),
            })
        })
        .collect()
}

/// Parse an HF `/resolve/<rev>/<path>` URL back into an [`HfSource`].
///
/// Expected shape:
///     https://huggingface.co/<owner>/<name>/resolve/<rev>/<path...>
///
/// Path may contain slashes (e.g. `onnx/model.onnx`) — the parser
/// keeps everything after `/resolve/<rev>/` as the artifact path.
pub fn parse_hf_resolve_url(url: &str) -> Option<HfSource> {
    let stripped = url.strip_prefix("https://huggingface.co/")?;
    // Split on `/resolve/` — everything left is `owner/name`, right
    // is `<rev>/<path>`.  HF's `/tree/` browser URLs and any other
    // route without `/resolve/` return None so the caller sees a
    // clean parse failure instead of a mangled fetch.
    let (repo, after_resolve) = stripped.split_once("/resolve/")?;
    if repo.is_empty() || !repo.contains('/') {
        return None;
    }
    let (revision, path) = after_resolve.split_once('/')?;
    if revision.is_empty() || path.is_empty() {
        return None;
    }
    Some(HfSource {
        repository: repo.into(),
        revision: revision.into(),
        path: path.into(),
        repo_type: HfRepoType::Model,
    })
}

/// Fetch every entry sequentially into place, creating parent dirs
/// as needed.  Sync API — spawns its own tokio runtime so the CLI
/// stays a normal `fn main`.
///
/// Returns `Ok(total_bytes)` on success.  On the first failure,
/// aborts + returns the error; already-written files stay on disk
/// (matches curl's per-file semantic).
pub fn fetch_all_blocking(fetches: &[HfFetch]) -> Result<u64, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("tokio runtime: {e}"))?;

    rt.block_on(async {
        // Auth precedence: HF_TOKEN env → bearer token; unset →
        // anonymous.  Matches cognitionc fetch-hf's auth path.
        let auth: Arc<dyn Auth> = Arc::new(HfTokenAuth::from_env());
        let http = HttpOrigin::new(reqwest_client()?, auth);
        let mut origin = HuggingfaceOrigin::new("https://huggingface.co", http);

        // Client-side Xet CAS reconstruction — plugs an
        // implementation of `cognition_xet::XetReconstruction` so
        // `HuggingfaceOrigin` routes Xet-backed artifacts through
        // direct-CAS byte-range fetches (chunk-level dedup) instead
        // of falling through to `/resolve`'s server-side path.
        //
        // Manifests without a `xet: { file_id }` field fall through
        // to `/resolve` regardless, so this is purely additive — no
        // regression for non-Xet-backed files.
        //
        // Env override to disable — see DISABLE_XET_CAS_ENV.
        if std::env::var_os(DISABLE_XET_CAS_ENV).is_none() {
            let cas: Arc<dyn XetReconstruction> = Arc::new(
                XetCasClient::builder().hf_token_from_env().build(),
            );
            origin = origin.with_xet_reconstruction(cas);
        }

        let mut total: u64 = 0;
        for f in fetches {
            total += fetch_one(&origin, f).await?;
        }
        Ok(total)
    })
}

fn reqwest_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(10))
        .build()
        .map_err(|e| format!("reqwest client: {e}"))
}

async fn fetch_one(origin: &HuggingfaceOrigin, f: &HfFetch) -> Result<u64, String> {
    if let Some(parent) = Path::new(&f.local_path).parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }

    eprintln!(
        "cognition-hf fetch: {} → {}",
        f.display_url,
        f.local_path.display()
    );

    let mut stream = origin
        .fetch(&SourceRef::Huggingface(f.source.clone()))
        .await
        .map_err(|e| format!("HuggingfaceOrigin::fetch({}): {e}", f.display_url))?;

    // Stream into a `.tmp` sibling, rename atomically on completion
    // so a killed fetch leaves no half-written model.safetensors that
    // fools later `--skip-existing` heuristics.  Same discipline as
    // cognition-t5-runner's fetch_one.
    let tmp_path = f.local_path.with_extension("wasm-tmp");
    let mut file = tokio::fs::File::create(&tmp_path)
        .await
        .map_err(|e| format!("create {}: {e}", tmp_path.display()))?;

    let mut total: u64 = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("stream chunk: {e}"))?;
        total += chunk.len() as u64;
        use tokio::io::AsyncWriteExt;
        file.write_all(&chunk)
            .await
            .map_err(|e| format!("write chunk: {e}"))?;
    }
    use tokio::io::AsyncWriteExt;
    file.flush().await.map_err(|e| format!("flush: {e}"))?;
    drop(file);
    tokio::fs::rename(&tmp_path, &f.local_path)
        .await
        .map_err(|e| {
            format!(
                "rename {} -> {}: {e}",
                tmp_path.display(),
                f.local_path.display()
            )
        })?;
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hf_resolve_url_with_flat_path() {
        let s = parse_hf_resolve_url(
            "https://huggingface.co/openai/whisper-tiny.en/resolve/main/config.json",
        )
        .expect("parses");
        assert_eq!(s.repository, "openai/whisper-tiny.en");
        assert_eq!(s.revision, "main");
        assert_eq!(s.path, "config.json");
        assert_eq!(s.repo_type, HfRepoType::Model);
    }

    #[test]
    fn parses_hf_resolve_url_with_nested_path() {
        let s = parse_hf_resolve_url(
            "https://huggingface.co/Xenova/vit-base-patch16-224/resolve/main/onnx/model.onnx",
        )
        .expect("parses");
        assert_eq!(s.repository, "Xenova/vit-base-patch16-224");
        assert_eq!(s.path, "onnx/model.onnx");
    }

    #[test]
    fn rejects_non_hf_url() {
        assert!(parse_hf_resolve_url("https://example.com/foo").is_none());
    }

    #[test]
    fn rejects_hf_url_without_resolve_segment() {
        assert!(parse_hf_resolve_url(
            "https://huggingface.co/openai/whisper-tiny.en/tree/main/config.json"
        )
        .is_none());
    }

    #[test]
    fn disable_env_var_string_matches_documented_name() {
        // The env variable's spelling is user-facing (docs + CLI
        // messages reference it), so pin it as a string test to
        // catch accidental renames.  Callers set this to disable
        // client-side Xet CAS reconstruction.
        assert_eq!(DISABLE_XET_CAS_ENV, "COGNITION_HF_DISABLE_XET_CAS");
    }

    #[test]
    fn xet_cas_client_builds_from_env_defaults() {
        // Smoke — the builder + `hf_token_from_env` path compiles
        // and produces an `XetReconstruction` impl.  Doesn't
        // exercise the network; just verifies the wiring shape
        // stays valid as the xet-wasm API evolves.
        let cas: std::sync::Arc<dyn XetReconstruction> =
            std::sync::Arc::new(XetCasClient::builder().hf_token_from_env().build());
        // Trait-object cast succeeded; nothing more to assert.
        let _ = cas;
    }

    #[test]
    fn realize_fetches_from_a_plan_shape() {
        let cmds = vec![FetchCommand {
            url: "https://huggingface.co/openai/whisper-tiny.en/resolve/main/model.safetensors"
                .into(),
            local_path: "/tmp/w/model.safetensors".into(),
            runtime_slot: "weights".into(),
        }];
        let realized = realize_fetches(&cmds).expect("realizes");
        assert_eq!(realized.len(), 1);
        assert_eq!(realized[0].source.path, "model.safetensors");
        assert_eq!(
            realized[0].local_path,
            PathBuf::from("/tmp/w/model.safetensors")
        );
    }
}
