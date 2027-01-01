# Contributing to runx

## Getting started

New contributors cannot push directly to `main` (enforced by the `main-protection` ruleset). Browse issues labeled [`good first issue`](https://github.com/aryankahar31/runx/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22) to find a small starting task, then fork the repository on GitHub and clone your fork:

```bash
# First click "Fork" on https://github.com/aryankahar31/runx to create your copy
git clone https://github.com/<your-username>/runx.git && cd runx
git remote add upstream https://github.com/aryankahar31/runx.git
git checkout -b docs/short-description   # or feat/…, fix/…, chore/…
```

**Repository tour:** See [docs/architecture.md](docs/architecture.md) for the end-to-end flow and [AGENTS.md](AGENTS.md) for critical invariants (notably the `src/runtime.rs::resolve_runtime` security chokepoint, `RESERVED_COMMANDS` in `src/main.rs`, and isolating tests with `RUNX_HOME` instead of `HOME`). The crate modules under `src/` are:

- `main.rs` / `lib.rs` / `flags.rs` / `error.rs`: CLI entry point, clap routing, shared exports, flags, and error types.
- `config.rs` / `detect.rs` / `lock.rs` / `dep.rs`: `runx.toml` parsing, project auto-detection, lockfile handling, and dependency helpers.
- `version.rs` / `runtime.rs` / `registry.rs`: version parsing/ranges, runtime resolution chokepoint, and tool registry definitions.
- `downloader.rs` / `http.rs` / `extractor.rs` / `cache.rs` / `cli_cache.rs`: downloads, HTTP client, archive extraction, and atomic `~/.runx` caching.
- `executor.rs` / `readiness.rs` / `self_update.rs`: isolated child-process execution, readiness checks, and self-updates.

**Local equivalents for CI jobs** (see `.github/workflows/ci.yml`):

- Test matrix (`ubuntu-latest`, `macos-latest`, `windows-latest`): `cargo fmt -- --check`, `cargo clippy --all-targets --all-features --locked -- -D warnings`, `cargo test --locked`, `cargo build --release --locked`, and the fresh-project smoke test (runs the release binary against a temp `runx.toml` and verifies the downloaded Node version; see the smoke test steps in `.github/workflows/ci.yml`).
- MSRV (`1.88`): `cargo +1.88 check --all-features --locked`.
- Packaging templates: `packaging/validate.sh` and `cd packaging/npm && npm test`.
- Coverage (Linux, >=85% lines): `cargo llvm-cov --locked --lcov --output-path lcov.info --fail-under-lines=85`.
- Website check: see `.github/workflows/website.yml`.

## Prerequisites

A stable Rust toolchain (1.88 or newer) via [rustup](https://rustup.rs), including the
`rustfmt` and `clippy` components — CI runs all three.

## Build and test

```bash
git clone https://github.com/aryankahar31/runx.git && cd runx

cargo fmt -- --check                                      # formatting
cargo clippy --all-targets --all-features -- -D warnings  # lints, warnings are errors
cargo test                                                # full suite
cargo build --release                                     # produce target/release/runx
```

All four must pass locally before opening a PR — CI runs exactly these on
every PR (see `.github/workflows/ci.yml`). For a fast iteration loop on the
integration suite alone:

```bash
cargo test --test cli_integration <name-filter>
```

## Coverage

CI runs `cargo-llvm-cov` on Linux and fails the build below **85% line
coverage** (the measured baseline at the time the gate was added is ~89.5%).
The lcov report is uploaded as the `coverage-lcov` artifact on every run.

To reproduce locally (requires [`cargo-llvm-cov`](https://github.com/taiki-e/cargo-llvm-cov)
and the `llvm-tools-preview` component):

```bash
cargo install cargo-llvm-cov
rustup component add llvm-tools-preview
cargo llvm-cov --summary-only                  # terminal summary
cargo llvm-cov --lcov --output-path lcov.info  # full per-line lcov report
```

## Workflow: branch → PR → CI → merge

1. Branch from `main` using a scoped name (`feat/…`, `fix/…`, `docs/…`,
   `chore/…`).
2. Open a PR against `main`. Never push directly to `main`.
3. Wait for CI to be green on **all three** platforms. The required checks are
   `Test (ubuntu-latest)`, `Test (macos-latest)` and `Test (windows-latest)`,
   enforced strictly (the branch must be up to date with `main`) by the
   `main-protection` ruleset.
4. Merge only after all three checks are green.

Commit messages follow the existing style: a `feat(scope):`, `fix(scope):`,
`docs:`, `chore:` or `test:` prefix.

## How releases are cut

1. Bump the version in `Cargo.toml` through a normal PR
   (`chore: bump version to X.Y.Z`) and merge it.
2. Wait for the CI workflow run **on `main` for that exact merge SHA** to be
   green.
3. Tag that SHA `vX.Y.Z` and push the tag.
4. The Release workflow (`.github/workflows/release.yml`) refuses to build
   unless a successful `ci.yml` **push** run exists for the tagged SHA (its
   `verify-ci` job). It then builds all platform archives, signs them with
   cosign keyless, and publishes the GitHub release with checksums.

Never tag a commit whose CI push run has not finished green — the release
workflow will fail the tag rather than publish unverified artifacts.
