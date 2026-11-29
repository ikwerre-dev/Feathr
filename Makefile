.PHONY: check fmt test release serve frontend bench

check:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings
	cargo test --workspace

fmt:
	cargo fmt --all

test:
	cargo test --workspace

release:
	cargo build --release -p feathr-cli

serve: release
	./target/release/feathr serve

frontend:
	cd frontend && npm install && npm run dev

bench: release
	cd bench && npm install && node run.mjs
