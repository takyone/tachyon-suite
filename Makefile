.PHONY: test check verify build bundle install hooks clean

APP ?= all

test:
	RUSTFLAGS="-D warnings" cargo test --workspace

check:
	RUSTFLAGS="-D warnings" cargo check --workspace --all-targets

verify: check test
	@if [ -x scripts/verify_no_telemetry.sh ]; then \
		./scripts/verify_no_telemetry.sh --workspace; \
	fi
	@if command -v stla >/dev/null 2>&1; then \
		for spec in specs/*.tla; do \
			cfg="$${spec%.tla}.cfg"; \
			if [ -f "$$cfg" ]; then \
				echo "==> Checking $$spec"; \
				stla tlc -cleanup -config "$$cfg" "$$spec"; \
			fi; \
		done; \
	else \
		echo "Note: stla not found in PATH; skipping TLA+ model checks."; \
	fi
	@if command -v verus >/dev/null 2>&1; then \
		echo "==> Verifying crates/tachyon-policy/src/verus_specs.rs"; \
		verus --crate-type=lib crates/tachyon-policy/src/verus_specs.rs; \
	else \
		echo "Note: verus not found in PATH; skipping Verus proofs."; \
	fi

build:
	RUSTFLAGS="-D warnings" cargo build --workspace --release

bundle: build
	@if [ -x scripts/bundle.sh ]; then \
		./scripts/bundle.sh $(APP); \
	else \
		echo "scripts/bundle.sh not found yet." >&2; \
		exit 1; \
	fi

install:
	@./scripts/bundle.sh $(APP) --install

hooks:
	@if [ -d .githooks ]; then \
		chmod +x .githooks/* 2>/dev/null || true; \
		git config core.hooksPath .githooks; \
		echo "Configured git core.hooksPath -> .githooks"; \
	else \
		echo "No .githooks directory found yet."; \
	fi

clean:
	cargo clean
	rm -rf dist
