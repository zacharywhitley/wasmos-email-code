.PHONY: all setup fetch build component test clean

all: fetch build component

setup:
	bash scripts/setup-wasi-sdk.sh

fetch:
	bash scripts/fetch.sh

build:
	bash scripts/build.sh

component:
	bash scripts/build-component.sh

test:
	cd tests/smoke && cargo run -- ../../dist/tpm-ephemeral.component.wasm

clean:
	rm -rf build dist
