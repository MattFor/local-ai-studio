# Contributing

Bug reports help as much as code. The issue forms ask for what is needed.

## Building

Rust 1.88 or newer, and a Linux host.

```sh
cargo build
cargo test
```

## Before a pull request

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
ruff check . && ruff format --check .
shellcheck install.sh toggle.sh scripts/ai-cli
shfmt -d -i 4 -ci -bn install.sh toggle.sh scripts/ai-cli
npx prettier@3.9.6 --check .
```

Commit messages: imperative, sentence case, no full stop, under 72 characters.
Put formatting-only changes in their own commit. Put user-visible changes under `## [Unreleased]` in `CHANGELOG.md`.

## Releasing

To rehearse a release, run `release.yml` by hand. It builds every Linux target and publishes nothing.
