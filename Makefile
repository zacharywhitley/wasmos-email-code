.PHONY: help ci ci-list ci-lint ci-links ci-editorconfig fmt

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
