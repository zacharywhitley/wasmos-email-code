//! Pre-flight advisories on a composed [`ImportPlan`].  Called by
//! `cognition-hf plan` before `--exec` and before printing the
//! shell one-liner.  Surfaces gotchas that would otherwise show up
//! as opaque runtime errors — missing per-model plugs, aspirational
//! runtime components, bundle-layout conventions each capability
//! family carries.
//!
//! Historically lived in `bin/cognition_hf.rs`; extracted to the
//! lib so unit tests can drive individual warning arms without
//! shelling out through the CLI.

use crate::plan::runtime_component_is_aspirational;
use crate::{ImportPlan, SemanticCapability};

/// Emit human-readable warnings covering a composed plan.
///
/// * **Per-model plugs the plan carries but the caller hasn't
///   supplied via `--extra-plug`** — the composed artifact will
///   have an unresolved import at its boundary.  A tokenizer /
///   tokenizer-source plug missing at compose time means the host
///   has to satisfy it at runtime OR the composed wasm won't
///   instantiate.
///
/// * **Whisper-family cards need the non-merged decoder ONNX.**
///   Xenova's `decoder_model_merged.onnx` expects a
///   `use_cache_branch` input the guest doesn't pass — hint at
///   `decoder_model.onnx` instead.
///
/// * **VED-family Recognize cards need a two-bundle runtime
///   layout** — the encoder + decoder `.onnx` files split into
///   sibling subdirs the guest's two `inf::load` calls resolve to.
///
/// * **Aspirational-or-skeleton runtime components** — a compose
///   may succeed but the composed artifact won't run real inference
///   yet.
///
/// * **ONNX weights on a canonical HF repo that ships only
///   safetensors** — hint at the community Xenova / onnx-community
///   mirrors.
pub fn preflight_warnings(plan: &ImportPlan, extra_plugs: &[String]) -> Vec<String> {
    let mut warns = Vec::new();

    // Collect --extra-plug names for a quick membership check.
    let extra_names: std::collections::HashSet<&str> = extra_plugs
        .iter()
        .map(|s| s.split('=').next().unwrap_or(""))
        .collect();

    // Per-model plug coverage: plugs with satisfier_crate=None are
    // the caller's job.  Some are host-provided (`cancel`,
    // `cancel-signal`, `tesseract-run`) — never emitted as an
    // import at wit-bindgen DCE time, so no warning needed.
    // Others (tokenizer / tokenizer-source / ocr-model-provider
    // that the plan lists but auto-plugs don't cover) really do
    // need a --extra-plug arg.
    for plug in &plan.plugs {
        if plug.satisfier_crate.is_some() {
            continue;
        }
        let is_host_provided = matches!(
            plug.name.as_str(),
            "cancel" | "cancel-signal" | "tesseract-run"
        );
        if is_host_provided {
            continue;
        }
        if !extra_names.contains(plug.name.as_str()) {
            warns.push(format!(
                "plug {:?} ({}) has no auto-satisfier and no --extra-plug supplied — \
                 the composed artifact will have an unresolved import at its boundary. \
                 Supply via --extra-plug {}=<path/to/wasm> at plan time.",
                plug.name, plug.required_interface, plug.name,
            ));
        }
    }

    // Aspirational-or-skeleton runtime component.  The routing
    // table maps some cards (Detect RT-DETR, Embed MiniLM) to
    // crates that are EITHER missing from the workspace entirely
    // OR present as skeleton stubs that return "unsupported" at
    // runtime.  Warn loudly so a downstream operator isn't
    // surprised.
    if runtime_component_is_aspirational(&plan.runtime_component) {
        warns.push(format!(
            "runtime component `{}` is aspirational-or-skeleton — the crate \
             either isn't in the workspace yet OR ships as a stub that \
             returns `unsupported` at runtime.  Plan is honest about the \
             model shape's requirements; the composed artifact won't run \
             real inference until the crate's implementation catches up.  \
             See plan.rs::route_capability's per-family sub-branches.",
            plan.runtime_component,
        ));
    }

    // Whisper-family decoder ONNX gotcha.
    if plan.capability == SemanticCapability::Transcribe {
        warns.push(
            "when laying out the model dir at runtime, use \
             `decoder_model.onnx` (renamed to `model.onnx` in the \
             `whisper-decoder/` bundle); the `decoder_model_merged.onnx` \
             variant Xenova ships requires a `use_cache_branch` input \
             the guest doesn't pass."
                .into(),
        );
    }

    // Recognize (VED sub-branch — TrOCR / Donut / Nougat) shares
    // whisper's two-bundle runtime layout.
    if plan.capability == SemanticCapability::Recognize
        && plan.runtime_component == "trocr-recognize-component"
    {
        warns.push(
            "when laying out the model dir at runtime, split HF's Xenova/onnx-community \
             VED bundle into TWO sibling subdirs matching the guest's `inf::load` calls: \
             `trocr-encoder/model.onnx` (renamed from `encoder_model.onnx`) and \
             `trocr-decoder/model.onnx` (renamed from `decoder_model.onnx`).  Copy \
             `config.json`, `preprocessor_config.json`, `generation_config.json`, and \
             `tokenizer.json` into BOTH bundles so `inference-provider-ort` surfaces \
             them via `model.metadata(...)` on either graph.  The `tokenizer.json` \
             copy is what the guest hands to `TokenizerHandle::from_json` at load time \
             — the composed tokenizer-source plug reads no files itself."
                .into(),
        );
    }

    // ONNX-runtime weights fetch will 404 on canonical HF repos
    // that ship only safetensors / pytorch_model.bin.
    if plan
        .artifacts
        .iter()
        .any(|a| a.runtime == "weights" && a.path.ends_with(".onnx"))
    {
        let shortname = plan
            .source
            .repo
            .rsplit('/')
            .next()
            .unwrap_or(&plan.source.repo);
        warns.push(format!(
            "weights path is `{}`; if the canonical HF repo ({}) doesn't \
             ship ONNX (most don't — check Files tab on huggingface.co), \
             re-plan against a community mirror: \
             `--repo Xenova/{shortname}` or `--repo onnx-community/{shortname}`.",
            plan.artifacts
                .iter()
                .find(|a| a.runtime == "weights")
                .map(|a| a.path.as_str())
                .unwrap_or(""),
            plan.source.repo,
        ));
    }

    warns
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::{HuggingfaceCard, HuggingfaceConfig};

    fn whisper_card() -> HuggingfaceCard {
        HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "whisper".to_string(),
                architectures: vec!["WhisperForConditionalGeneration".to_string()],
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn trocr_card() -> HuggingfaceCard {
        HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "vision-encoder-decoder".to_string(),
                architectures: vec!["VisionEncoderDecoderModel".to_string()],
                pipeline_tag: Some("image-to-text".to_string()),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn whisper_warns_on_missing_tokenizer_extra_plug() {
        let plan =
            ImportPlan::from_card(&whisper_card(), "openai/whisper-tiny.en", "main").unwrap();
        let warns = preflight_warnings(&plan, &[]);
        assert!(
            warns
                .iter()
                .any(|w| w.contains("tokenizer") && w.contains("no auto-satisfier")),
            "expected tokenizer plug warning; got {:?}",
            warns,
        );
    }

    #[test]
    fn whisper_suppresses_tokenizer_warn_when_extra_plug_supplied() {
        let plan =
            ImportPlan::from_card(&whisper_card(), "openai/whisper-tiny.en", "main").unwrap();
        let warns = preflight_warnings(
            &plan,
            &["tokenizer=/tmp/tokenizer.wasm".to_string()],
        );
        assert!(
            !warns
                .iter()
                .any(|w| w.contains("plug \"tokenizer\"") && w.contains("no auto-satisfier")),
            "did not expect tokenizer plug warning; got {:?}",
            warns,
        );
    }

    #[test]
    fn whisper_always_warns_on_decoder_model_merged_gotcha() {
        let plan =
            ImportPlan::from_card(&whisper_card(), "openai/whisper-tiny.en", "main").unwrap();
        let warns = preflight_warnings(
            &plan,
            &["tokenizer=/tmp/tokenizer.wasm".to_string()],
        );
        assert!(
            warns.iter().any(|w| w.contains("decoder_model_merged.onnx")),
            "expected whisper decoder gotcha warning; got {:?}",
            warns,
        );
    }

    #[test]
    fn trocr_does_not_need_extra_plug_warning() {
        // tokenizer-source has satisfier_crate=Some(...) since
        // 39f06398, so no warning about missing extra-plug even
        // with an empty extra_plugs list.
        let plan =
            ImportPlan::from_card(&trocr_card(), "microsoft/trocr-base-printed", "main")
                .unwrap();
        let warns = preflight_warnings(&plan, &[]);
        assert!(
            !warns.iter().any(|w| w.contains("no auto-satisfier")),
            "trocr plan should not need an --extra-plug; got {:?}",
            warns,
        );
    }

    #[test]
    fn trocr_warns_on_ved_bundle_layout() {
        let plan =
            ImportPlan::from_card(&trocr_card(), "microsoft/trocr-base-printed", "main")
                .unwrap();
        let warns = preflight_warnings(&plan, &[]);
        assert!(
            warns
                .iter()
                .any(|w| w.contains("trocr-encoder") && w.contains("trocr-decoder")),
            "expected VED bundle-layout warning; got {:?}",
            warns,
        );
    }

    #[test]
    fn onnx_weights_on_canonical_repo_suggests_xenova_mirror() {
        // Whisper canonical repo ships safetensors; the weights
        // plan lists a `.onnx` path — plan.rs's route_weights knows
        // ORT needs ONNX and lists the expected path.
        let plan =
            ImportPlan::from_card(&whisper_card(), "openai/whisper-tiny.en", "main").unwrap();
        let warns = preflight_warnings(
            &plan,
            &["tokenizer=/tmp/tokenizer.wasm".to_string()],
        );
        assert!(
            warns
                .iter()
                .any(|w| w.contains("Xenova/whisper-tiny.en")),
            "expected Xenova mirror hint; got {:?}",
            warns,
        );
    }
}
