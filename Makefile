.PHONY: all setup fetch build component clean

all: fetch build component

setup:
	bash scripts/setup-wasi-sdk.sh

fetch:
	bash scripts/fetch.sh

build:
	bash scripts/build.sh

component:
	bash scripts/build-component.sh

clean:
	rm -rf build dist
