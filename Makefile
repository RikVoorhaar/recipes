.PHONY: ci fmt clippy test test-python schema-check wasm-target worker-check container-build clear-pdf-cache

# Keep CI and local runs on the same smaller debug profiles.
export CARGO_PROFILE_DEV_DEBUG ?= 0
export CARGO_PROFILE_TEST_DEBUG ?= 0

ci: fmt clippy test test-python schema-check

fmt:
	cargo fmt --all -- --check
	cargo fmt --manifest-path recipe-worker/Cargo.toml -- --check

clippy: wasm-target
	cargo clippy --workspace --all-targets -- -D warnings
	cargo clippy --manifest-path recipe-worker/Cargo.toml --target wasm32-unknown-unknown -- -D warnings

test:
	cargo test --workspace

test-python:
	python3 -m unittest discover -s tests -p 'ops*_test.py' -v

schema-check:
	python3 scripts/check_diesel_schema.py

# CI installs only the host toolchain, and workflow files need a token scope
# that isn't always available. Installing the target here keeps the Worker
# compile check in CI without duplicating it in the workflow.
wasm-target:
	rustup target add wasm32-unknown-unknown

worker-check: wasm-target
	cargo check --manifest-path recipe-worker/Cargo.toml --target wasm32-unknown-unknown

clear-pdf-cache:
	cargo run -p recipe-app -- clear-pdf-cache

IMAGE ?= recipes-local:dev
container-build:
	docker build -t $(IMAGE) .
