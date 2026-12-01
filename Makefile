build:
	@cargo build

test:
	@cargo nextest run --all-features

# Tests that start the locally installed Google Chrome (no Google account involved).
test-live:
	@cargo test -p gflow-core --test chrome -- --ignored

# The tests and the Chrome smoke test on Linux (Debian, Chromium, ffmpeg) in a container.
# seccomp=unconfined lets Chromium's sandbox create its namespaces under Docker.
test-linux:
	@docker build -q -f docker/linux-test.Dockerfile -t gf-linux-test docker
	@docker run --rm --security-opt seccomp=unconfined -v "$(CURDIR)":/src:ro \
		-v gf-rustup:/home/gf/.rustup -v gf-cargo:/home/gf/.cargo/registry -v gf-target:/home/gf/target \
		gf-linux-test bash -c 'cargo test --workspace --locked && cargo test -p gflow-core --locked --test chrome -- --ignored'

fmt:
	@cargo +nightly fmt

lint:
	@cargo clippy --workspace --all-targets -- -D warnings

lint-pedantic:
	@cargo clippy --workspace --all-targets -- -D warnings -W clippy::pedantic

# The full Rust gate: build, test, format check, lint.
check: build test lint
	@cargo +nightly fmt -- --check

audit:
	@cargo audit
	@cargo deny check

install:
	@cargo install --path apps/cli --locked

check-agent-sync:
	@cmp -s CLAUDE.md AGENTS.md || { \
		echo "AGENTS.md must stay in sync with CLAUDE.md"; \
		echo "Update both files with the same shared project instructions."; \
		exit 1; \
	}
	@tmp_dir=$$(mktemp -d); \
	trap 'rm -rf "$$tmp_dir"' EXIT; \
	cp -R .claude/skills "$$tmp_dir/expected-skills"; \
	find "$$tmp_dir/expected-skills" -name SKILL.md -exec perl -0pi -e 's/CLAUDE\.md/AGENTS.md/g; s/Claude/Codex/g; s/claude/codex/g' {} +; \
	diff -ru --exclude agents "$$tmp_dir/expected-skills" .agents/skills || { \
		echo "Codex skills must stay in sync with Claude skills after Claude-to-Codex renaming."; \
		echo "Update .claude/skills first, then mirror the shared content into .agents/skills."; \
		exit 1; \
	}

release:
	@VERSION=$$(cargo metadata --no-deps --format-version 1 | jq -r '.packages[] | select(.name == "gf") | .version'); \
	git cliff --tag "v$$VERSION" -o CHANGELOG.md && \
	git add CHANGELOG.md && \
	(git commit -m "docs: changelog for v$$VERSION" || true) && \
	cargo release tag --execute --no-confirm && \
	git push origin master && \
	cargo release push --execute --no-confirm && \
	cargo publish --workspace --locked

update-submodule:
	@git submodule update --init --recursive --remote

.PHONY: build test test-live test-linux fmt lint lint-pedantic check audit install check-agent-sync release update-submodule
