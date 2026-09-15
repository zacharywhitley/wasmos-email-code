.PHONY: help ci ci-list ci-lint ci-links ci-editorconfig fmt wit-deps wit-deps-check wit-deps-link

help: ## Show this help
	@awk 'BEGIN {FS = ":.*##"; printf "\nUsage:\n  make \033[36m<target>\033[0m\n\nTargets:\n"} /^[a-zA-Z_-]+:.*?##/ { printf "  \033[36m%-20s\033[0m %s\n", $$1, $$2 }' $(MAKEFILE_LIST)

ci: ## Run the full CI workflow locally via act
	act push --workflows .github/workflows/ci.yml

ci-list: ## List the CI jobs act would run
	act push --workflows .github/workflows/ci.yml --list

ci-lint: ## Run only the markdown lint job locally
	act push --workflows .github/workflows/ci.yml --job lint-markdown

ci-links: ## Run only the link check job locally
	act push --workflows .github/workflows/ci.yml --job check-links

ci-editorconfig: ## Run only the editorconfig job locally
	act push --workflows .github/workflows/ci.yml --job editorconfig

fmt: ## Format Rust code (once runtime/ has code)
	@if [ -f runtime/Cargo.toml ]; then cd runtime && cargo fmt --all; else echo "No Rust code yet under runtime/"; fi

wit-deps: ## Fetch WIT dependencies pinned in wit/deps.toml
	@command -v wit-deps >/dev/null 2>&1 || { \
	  echo "wit-deps not found. Install with: cargo install wit-deps-cli"; \
	  exit 1; \
	}
	# wit-deps-cli defaults to `--manifest wit/deps.toml` relative to
	# cwd, so run from repo root — a `cd wit &&` prefix breaks it by
	# looking at `wit/wit/deps.toml`.
	wit-deps update
	$(MAKE) wit-deps-link

wit-deps-check: ## Verify WIT deps are up-to-date without modifying them
	@command -v wit-deps >/dev/null 2>&1 || { \
	  echo "wit-deps not found. Install with: cargo install wit-deps-cli"; \
	  exit 1; \
	}
	wit-deps lock --check

# Materialise the WASI subset the FC-0004 `verifier` world imports
# (wasi:clocks, wasi:random, and their wasi:io/poll transitive dep)
# under `wit/core/deps/` as symlinks into the wit-deps output at
# `wit/deps/`, plus the FortuneCookie sibling packages the verifier
# world also imports (`fortunecookie:types`, `fortunecookie:evidence`,
# `fortunecookie:authorization`). This lets
# `wasm-tools component wit wit/core/` and the `fc-runtime-wasmtime`
# bindgen invocation resolve the widened world without dragging in the
# WASI packages (`wasi:http`, `wasi:sockets`) that pin older versions
# and would clash at resolve time.
#
# `wit/authorization/deps/types` is also materialised so
# `wasm-tools component wit wit/authorization/` parses standalone —
# `fortunecookie:authorization/{grants,authorizer}` now `use` the
# shared FC-0004 vocabulary from `fortunecookie:types@0.1.0` instead
# of inlining it.
#
# `wit/broker/deps/{types,authorization}` and
# `wit/revocation/deps/types` mirror the same pattern for the broker
# and revocation packages. `wit/broker/{audit,broker}.wit` and
# `wit/revocation/types.wit` now `use fortunecookie:types/types` for
# the shared FC-0004 vocabulary — including `attribute` — directly
# rather than going through the `fortunecookie:core/types` shim, so
# revocation is now a true peer package with no residual dep on
# `wit/core/`.
wit-deps-link: ## Materialise wit/{core,authorization,broker,revocation}/deps symlinks for the FC-0004 slice
	@mkdir -p wit/core/deps
	@ln -sfn ../../deps/clocks     wit/core/deps/clocks
	@ln -sfn ../../deps/random     wit/core/deps/random
	@ln -sfn ../../deps/io         wit/core/deps/io
	@ln -sfn ../../types           wit/core/deps/types
	@ln -sfn ../../evidence        wit/core/deps/evidence
	@ln -sfn ../../authorization   wit/core/deps/authorization
	@ln -sfn ../../broker          wit/core/deps/broker
	@ln -sfn ../../deps/filesystem wit/core/deps/filesystem
	@ln -sfn ../../deps/http       wit/core/deps/http
	@ln -sfn ../../deps/cli        wit/core/deps/cli
	@ln -sfn ../../deps/sockets    wit/core/deps/sockets
	@mkdir -p wit/authorization/deps
	@ln -sfn ../../types           wit/authorization/deps/types
	@mkdir -p wit/broker/deps
	@ln -sfn ../../types           wit/broker/deps/types
	@ln -sfn ../../authorization   wit/broker/deps/authorization
	@ln -sfn ../../deps/filesystem wit/broker/deps/filesystem
	@ln -sfn ../../deps/http       wit/broker/deps/http
	@ln -sfn ../../deps/clocks     wit/broker/deps/clocks
	@ln -sfn ../../deps/io         wit/broker/deps/io
	@ln -sfn ../../deps/random     wit/broker/deps/random
	@ln -sfn ../../deps/cli        wit/broker/deps/cli
	@ln -sfn ../../deps/sockets    wit/broker/deps/sockets
	@mkdir -p wit/revocation/deps
	@ln -sfn ../../types           wit/revocation/deps/types
	# FC-0029 authorization-request package. Self-contained apart from
	# needing no external WIT — every type it uses lives in the same
	# package. Kept for completeness so a `deps/` dir exists even if
	# empty (future imports of wasi:clocks/monotonic-clock or similar
	# land under this dir).
	@mkdir -p wit/authorization-request/deps
	# FC-0030 human-contact package imports the shared `challenge`
	# record from `fortunecookie:authorization-request/human`.
	@mkdir -p wit/human-contact/deps
	@ln -sfn ../../authorization-request wit/human-contact/deps/authorization-request
	# FC-0030 human-response package imports the shared challenge +
	# response vocabulary and the `request-id` alias.
	@mkdir -p wit/human-response/deps
	@ln -sfn ../../authorization-request wit/human-response/deps/authorization-request
	# FC-0030 contact-registry package imports the shared `principal`
	# alias from authorization-request/types.
	@mkdir -p wit/contact-registry/deps
	@ln -sfn ../../authorization-request wit/contact-registry/deps/authorization-request
