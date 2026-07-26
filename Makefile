# wasmos Makefile — thin wrappers around cargo + `act` for local CI.
#
# The `ci*` targets run the pushed workflows locally via nektos/act so
# that while the repo is private (and remote Actions minutes are the
# constraint) contributors still get meaningful pre-push feedback.
# See docs/ci-local.md for the mechanics; .actrc pins the runner
# image and .github/act-event.json spoofs a public-repo push so the
# private-repo gate in every workflow job evaluates to false.

.DEFAULT_GOAL := help

ACT           ?= act
ACT_EVENT     := .github/act-event.json
ACT_ARGS      := --eventpath $(ACT_EVENT) --workflows .github/workflows/ci.yml

.PHONY: help ci ci-list ci-fmt ci-check ci-test ci-prefix-scan ci-build-guests ci-triangle ci-clean check-wit install-hooks

help:
	@printf 'wasmos make targets:\n'
	@printf '  make ci                  run every gated ci.yml job under act\n'
	@printf '  make ci-list             list the jobs act would run\n'
	@printf '  make ci-fmt              just fmt + clippy\n'
	@printf '  make ci-check            just cargo check (default + no-default-features)\n'
	@printf '  make ci-test             just cargo test\n'
	@printf '  make ci-prefix-scan      just scripts/check-prefixes.mjs (no runner needed)\n'
	@printf '  make ci-build-guests     just build-guests matrix\n'
	@printf '  make ci-triangle         run the cross-repo e2e-triangle workflow\n'
	@printf '  make ci-clean            drop act containers and images to force a fresh run\n'
	@printf '  make check-wit           fast local WIT-parse guard (no Docker required)\n'
	@printf '  make install-hooks       install .githooks/pre-commit (WIT lint + parse on .wit stages)\n'
	@printf '\nSee docs/ci-local.md for prerequisites (Docker + nektos/act).\n'

# Full ci workflow — parallels the remote runs on public.
ci:
	$(ACT) $(ACT_ARGS) push

ci-list:
	$(ACT) $(ACT_ARGS) push --list

ci-fmt:
	$(ACT) $(ACT_ARGS) push -j fmt-clippy

ci-check:
	$(ACT) $(ACT_ARGS) push -j check

ci-test:
	$(ACT) $(ACT_ARGS) push -j test

ci-build-guests:
	$(ACT) $(ACT_ARGS) push -j build-guests

# Prefix-scan doesn't need a runner — it's a Node script. Invoke
# directly for the fastest possible feedback loop; act still works
# via `make ci-prefix-scan-act` if you want the sandbox.
ci-prefix-scan:
	node scripts/check-prefixes.mjs

ci-prefix-scan-act:
	$(ACT) $(ACT_ARGS) push -j prefix-scan

# e2e-triangle checks out sibling repos (wasmbrowsers, wasmworkers).
# Locally this needs credentials that can read those private repos —
# the target will fail without them; that's expected.
ci-triangle:
	$(ACT) --eventpath $(ACT_EVENT) --workflows .github/workflows/e2e-triangle.yml push -j triangle

ci-clean:
	-docker ps -a --filter 'name=act-' -q | xargs -r docker rm -f
	-docker images 'catthehacker/ubuntu' -q | xargs -r docker rmi -f

# Fast pre-commit WIT-parse guard. `cargo check -p wasmos-runtime`
# forces every `wasmtime::component::bindgen!` in root src/lib.rs to
# walk the full `wit/deps/**` tree — this catches WIT parse
# regressions (missing types, undeclared packages, reserved-keyword
# collisions) in seconds without needing Docker / act. Run whenever
# a commit touches `.wit`. Complements `scripts/verify-staged.sh`,
# which lints WIT identifiers but does not invoke the parser.
check-wit:
	cargo check -p wasmos-runtime

# Point git at the tracked hooks dir. Opt-in — you run this once
# per clone. The hook fires on commits that touch any .wit file
# and runs both the identifier lint (scripts/wit-lint.sh) and the
# semantic parse guard (`cargo check -p wasmos-runtime`).
# Bypass with SKIP_WIT_LINT=1, SKIP_WIT_PARSE=1, SKIP_WIT=1, or
# git's --no-verify. See .githooks/pre-commit for details.
install-hooks:
	git config core.hooksPath .githooks
	@printf 'install-hooks: git core.hooksPath -> .githooks\n'
	@printf 'install-hooks: bypass with SKIP_WIT=1 or --no-verify.\n'
