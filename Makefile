.PHONY: build run test check firefox-host screen-access

build:
	cargo build --workspace --release --locked

run: build
	./scripts/run.sh

test:
	cargo test --workspace --release --locked

check: test
	cargo fmt --all --check
	cargo clippy --workspace --release --all-targets --locked -- -D warnings
	node --check firefox/background.js
	node --test scripts/test-firefox.cjs

firefox-host: build
	./scripts/firefox-host.sh

screen-access: build
	./target/release/command-server --request-screen
