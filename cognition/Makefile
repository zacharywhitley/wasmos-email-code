# Convenience wrappers around the commands run by .github/workflows/ci.yml.
# Nothing here is required to build the project — it just lets you
# reproduce a green CI locally without hand-typing the invocations.
#
# The recipes match the CI job names so `make test`, `make wit-check`,
# `make build-wasm`, `make browser-build` and `make ci` (all of them)
# stay in lock-step with the workflow. Anything with a ratcheted
# assertion (the wasm-size check, git diff) is repeated here so a diff
# between local + CI shows up in one place.

.PHONY: ci test wit-check build-wasm browser-build clean

# See README wart #2. Harmless on hosts that don't have Homebrew's
# libonnxruntime.pc installed; required on the ones that do.
export LIBONNXRUNTIME_NO_PKG_CONFIG := 1

WASM_CRATES := \
	-p inflect-component \
	-p detect-component \
	-p inference-provider-ort \
	-p inference-provider-tvm \
	-p phonemizer-provider-piper

# The `build-wasm` job also builds embed-component + embed-e5-component
# and then runs scripts/compose.sh — that recipe expects every crate
# that feeds a composed artifact to be built first. Keep this variable
# in sync with the workflow's `Build wasm components` step.
WASM_CRATES_BUILD := $(WASM_CRATES) -p embed-component -p embed-e5-component

WASM_TARGET := target/wasm32-wasip1/release
WASM_ARTIFACTS := \
	$(WASM_TARGET)/inflect_component.wasm \
	$(WASM_TARGET)/detect_component.wasm \
	$(WASM_TARGET)/inference_provider_ort.wasm \
	$(WASM_TARGET)/inference_provider_tvm.wasm \
	$(WASM_TARGET)/phonemizer_provider_piper.wasm \
	$(WASM_TARGET)/embed_component.wasm \
	$(WASM_TARGET)/embed_e5_component.wasm

# `scripts/compose.sh` (called by build-wasm) also produces these; kept
# separate so we can gate their sizes after the compose pass instead of
# tripping the "missing artifact" check before compose has run.
COMPOSED_ARTIFACTS := \
	$(WASM_TARGET)/inflect.composed.wasm \
	$(WASM_TARGET)/inflect.partial.wasm \
	$(WASM_TARGET)/inflect.composed.tvm.wasm \
	$(WASM_TARGET)/detect.composed.wasm \
	$(WASM_TARGET)/embed.composed.wasm \
	$(WASM_TARGET)/embed-e5.composed.wasm

ci: test wit-check build-wasm browser-build

# Mirrors the `test` job in .github/workflows/ci.yml. Requires
# `WASI_SDK_DIR` (default `~/.local/wasi-sdk`) so piper's build.rs can
# invoke cc-rs against wasi-sdk clang; see README §Persistent warts #4.
test:
	cargo component build --release $(WASM_CRATES)
	cargo test --workspace --release \
		-- --nocapture

# Mirrors the `wit-check` job. `cargo component build` regenerates
# `bindings.rs` (gitignored) but must NOT touch `wit/`; the diff step
# catches any accidental modification.
wit-check:
	cargo component build --release $(WASM_CRATES)
	git diff --exit-code -- wit/

# Mirrors the `build-wasm` job — same crate list, same size check,
# same compose step (needs `wac` + `wasm-tools` on PATH).
build-wasm:
	cargo component build --release $(WASM_CRATES_BUILD)
	@for f in $(WASM_ARTIFACTS); do \
		if [ ! -f $$f ]; then echo "missing $$f" >&2; exit 1; fi; \
		size=$$(wc -c < $$f); \
		printf '%-60s %10d bytes\n' $$f $$size; \
		if [ $$size -lt 4096 ] || [ $$size -gt 26214400 ]; then \
			echo "size out of range: $$f = $$size" >&2; exit 1; \
		fi; \
	done
	bash scripts/compose.sh
	@for f in $(COMPOSED_ARTIFACTS); do \
		if [ ! -f $$f ]; then echo "missing composed $$f" >&2; exit 1; fi; \
		size=$$(wc -c < $$f); \
		printf '%-60s %10d bytes\n' $$f $$size; \
		if [ $$size -lt 4096 ] || [ $$size -gt 26214400 ]; then \
			echo "size out of range: $$f = $$size" >&2; exit 1; \
		fi; \
	done

# Mirrors the `browser-build` job. Uses the same `build:component` +
# `build` scripts the workflow does.
browser-build:
	cd web && npm ci && npm run build:component && npm run build

clean:
	cargo clean
	rm -rf web/dist web/node_modules web/src/inflect
