# Contributing to Ode

Thanks for helping improve `ode`! Before opening a PR, please read [VISION.md](VISION.md) (especially the non-negotiables) and [GLOSSARY.md](GLOSSARY.md) so our terminology stays consistent.

## Prerequisites
- Rust toolchain pinned via `rust-toolchain.toml` (`1.98.1`, with `rustfmt` and `clippy`).
- macOS is the primary target; `cargo test --locked` runs the full unit, integration, and wiring-invariant suite.

## Local Setup
Enable the pre-commit hook:
```sh
git config core.hooksPath .githooks
```

## Required Verification Before Every PR
```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

CI also verifies the release build and the strict 200 ms timing budget:
```sh
cargo build --locked --release
cargo test --locked --release --lib -- taste::tests::rerank_500_candidates_under_200ms --exact
```

`fmt, clippy, test, release build` is a **required check** on `main` — PRs cannot merge red.

## Workflow & PR Hygiene
- Branch off `main`; never push directly to `main`.
- Keep PRs small and single-purpose (~100–300 lines changed when possible).
- Update `tests/wiring_invariants.rs` whenever you fix an unwired feature or IPC contract mismatch.
- Keep `GLOSSARY.md` accurate if you introduce a new canonical concept or identifier.
- Optional: if using `no-mistakes axi`, run `no-mistakes init` once and validate branches with `no-mistakes axi run` before merging.
- Never commit secrets, cookies, or hardcoded local absolute user paths.

## Reporting Bugs & Security Issues
- Use plain reproduction steps plus `ode --version` and relevant redacted output.
- Never include `cookies.txt` values, `SAPISIDHASH` headers, or signed `videoplayback` URLs in issues or PRs.
