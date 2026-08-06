# wasmos-crdt developer helpers.
#
# The .PHONY set makes every target rebuild every time — none of them
# produce tracked output files, they only wrap `cargo` / `act`.

.PHONY: help ci ci-fmt ci-wit ci-test test lint fmt fmt-check example guest-test guest-test-wasip2 guest-test-wasip3 clean

help: ## Show this help
	@awk 'BEGIN{FS=":.*##"; printf "Targets:\n"} /^[a-zA-Z_-]+:.*##/ { printf "  \033[36m%-14s\033[0m %s\n", $$1, $$2 }' $(MAKEFILE_LIST)

# --- Cloud CI, run locally --------------------------------------------

ci: ci-fmt ci-wit ci-test ## Run every CI job under act (identical to the workflow)

ci-fmt: ## Run only the fmt+clippy+tests job under act
	act push -j test

ci-wit: ## Run only the WIT validation job under act
	act push -j wit

ci-test: ## Alias for ci-fmt (kept for symmetry with the workflow's job id)
	act push -j test

# --- Cargo shortcuts (no container needed) ----------------------------

test: ## Run the workspace test suite without act
	cargo test --workspace --all-features

lint: ## Run clippy across the workspace at the workspace-pedantic level
	cargo clippy --workspace --all-targets -- -D warnings

fmt: ## Format every crate in-place
	cargo fmt --all

fmt-check: ## Check formatting (matches the CI gate)
	cargo fmt --all --check

example: ## Run the shared-config worked example
	cargo run --example shared_config -p wasmos-crdt-registry

# --- Guest-component integration test --------------------------------
#
# Feature-gated because it needs cargo-component + a wasm32-wasip1
# (or wasm32-wasip2) rustup target — see CONTRIBUTING.md's "Guest-
# component integration test" section. Deliberately NOT wired into
# `make test`: absence of the toolchain is not a regression, so the
# default developer flow keeps running whether the target is
# installed or not. The test itself skips cleanly with a diagnostic
# when either dependency is missing.
#
# The pair below reflects the wasip2 / wasip3 split. `guest-test`
# stays as an alias for `guest-test-wasip2` so pre-existing muscle
# memory still works. `guest-test-wasip3` runs the scaffolded p3
# path; the only test it carries is `#[ignore]d` today (no
# wasm32-wasip3 rustc target yet), so this recipe filters through
# to "0 passed / 1 ignored" until the guest tooling catches up.

guest-test: guest-test-wasip2 ## Alias for guest-test-wasip2 (backwards compat)

guest-test-wasip2: ## Run the wasip2 guest-component integration test (needs cargo-component + wasm32-wasip1)
	cargo test -p wasmos-crdt-host --features guest-wasip2 --test guest_integration

guest-test-wasip3: ## Run the wasip3 guest-component integration test (scaffolded; runtime test currently ignored)
	cargo test -p wasmos-crdt-host --features guest-wasip3 --test guest_integration_wasip3

# --- Cleanup ---------------------------------------------------------

clean: ## Delete cargo build outputs
	cargo clean
