# Contributing to pyward

Thank you for your interest in contributing to `pyward`!

## Development Setup

`pyward` is written in Rust (edition `2024`, `rust-version = "1.98"`) and packaged for Python ecosystems via [`maturin`](https://www.maturin.rs/) and [`uv`](https://docs.astral.sh/uv/).

```bash
git clone https://github.com/th2zz/pyward.git
cd pyward
rustup component add rustfmt clippy
uv tool install prek
```

## Verification Commands

Before opening a pull request, run the full verification suite:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run --release --bin pyward -- test-rules examples/rules
prek run --all-files
```

Follow the [Google Rust Style Guide](https://google.github.io/styleguide/rustguide.html) conventions documented in [AGENTS.md](./AGENTS.md) (`max_width = 100`, `unsafe_code = "forbid"`, no `unwrap()`/`dbg!`/`todo!` outside tests, and keep `crates/pyward-core` free of stdout/stderr printing).

## Documentation & Design Artifacts

Per [AGENTS.md](./AGENTS.md), design specifications, milestone plans, and Architecture Decision Records live under `docs/`:
- `docs/design-*.md` — Architecture & schema specifications
- `docs/plans/` — Milestone implementation plans
- `docs/adr/` — Architecture Decision Records

## Pull Request Expectations

- Add or update unit tests, `crates/pyward-core/tests/conformance.rs`, or `crates/pyward-cli/tests/e2e_cli.rs` for behavioral changes.
- Keep YAML rule schemas strict and document any new capabilities in [docs/rule-capabilities.md](./docs/rule-capabilities.md).
- Ensure `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, and `prek run --all-files` all pass with zero warnings or errors.

## Releasing & PyPI Publishing

- **Single source of truth:** `Cargo.toml` (`[workspace.package].version`) owns the package version. `pyproject.toml` declares `dynamic = ["version"]` so `maturin` derives wheel/sdist versions automatically without manual sync.
- **Bump a release version:**
  ```bash
  python3 scripts/bump_version.py --patch   # or --minor, --major, or X.Y.Z
  # Review CHANGELOG.md, then verify:
  prek run --all-files
  uv build
  uvx --from twine twine check --strict dist/*
  git commit -am "chore: release vX.Y.Z"
  git tag vX.Y.Z
  git push origin main --tags
  ```
- **PyPI Trusted Publishing (OIDC):** [`.github/workflows/release.yml`](./.github/workflows/release.yml) publishes wheels (`manylinux` x86_64/aarch64, `musllinux_1_2` x86_64/aarch64, macOS arm64/x86_64, Windows x64) and the source distribution as `pyward-rs` on PyPI on `v*` tags when the PyPI Trusted Publisher (`pyward-rs`, owner `th2zz`, repo `pyward`, workflow `release.yml`, environment `pypi`) and repository variable `ENABLE_PYPI_PUBLISH=true` are configured. You can also dry-run publishing via `workflow_dispatch` with `publish_testpypi=true`.
