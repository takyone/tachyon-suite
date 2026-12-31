.PHONY: test check verify build bundle install hooks clean

APP ?= all

test:
	RUSTFLAGS="-D warnings" cargo test --workspace

check:
	RUSTFLAGS="-D warnings" cargo check --workspace --all-targets

verify: check test
	@if [ -x scripts/verify_no_telemetry.sh ]; then \
		./scripts/verify_no_telemetry.sh; \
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

build:
	RUSTFLAGS="-D warnings" cargo build --workspace --release

bundle: build
	@if [ -x scripts/bundle.sh ]; then \
		./scripts/bundle.sh $(APP); \
	else \
		echo "scripts/bundle.sh not found yet." >&2; \
		exit 1; \
	fi

install: bundle
	@for name in Hub Notch Bar Mixer; do \
		app_dir="dist/Tachyon$${name}.app"; \
		lower="$$(printf '%s' "$$name" | tr '[:upper:]' '[:lower:]')"; \
		if [ -d "$$app_dir" ]; then \
			pkill -x "tachyon-$$lower" 2>/dev/null || true; \
			rm -rf "/Applications/Tachyon$${name}.app"; \
			cp -R "$$app_dir" /Applications/; \
			echo "Installed Tachyon$${name}.app to /Applications"; \
		fi; \
	done
	@if [ -x /Applications/TachyonHub.app/Contents/MacOS/tachyon-hub ]; then \
		mkdir -p "$$HOME/.local/bin"; \
		ln -sf /Applications/TachyonHub.app/Contents/MacOS/tachyon-hub "$$HOME/.local/bin/tachyonctl"; \
		echo "Linked ~/.local/bin/tachyonctl"; \
	fi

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
