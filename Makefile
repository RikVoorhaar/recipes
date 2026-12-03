.PHONY: ci fmt clippy test test-python schema-check container-build clear-pdf-cache

# Keep CI and local runs on the same smaller debug profiles.
export CARGO_PROFILE_DEV_DEBUG ?= 0
export CARGO_PROFILE_TEST_DEBUG ?= 0

ci: fmt clippy test test-python schema-check

fmt:
	cargo fmt --all -- --check

clippy:
	cargo clippy --workspace --all-targets -- -D warnings

test:
	cargo test --workspace

test-python:
	python3 -m unittest discover -s tests -p 'ops*_test.py' -v
	python3 -m unittest discover -s tests -p 'release_order_test.py' -v

schema-check:
	python3 scripts/check_diesel_schema.py

clear-pdf-cache:
	cargo run -p recipe-app -- clear-pdf-cache

IMAGE ?= recipes-local:dev
container-build:
	docker build -t $(IMAGE) .
