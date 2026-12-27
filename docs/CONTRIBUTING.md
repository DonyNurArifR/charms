# Contributing

## Setup

```sh
rustup toolchain install stable     # MSRV is 1.89
python3 -m venv .venv && . .venv/bin/activate
pip install maturin pytest numpy
maturin develop --release           # builds the extension into .venv
```

## Test

```sh
cargo test -p charms-core            # Rust unit and integration tests, no Python needed
PYO3_PYTHON=.venv/bin/python cargo test --workspace   # all Rust tests; the binding needs Python 3.10+
pytest -q                           # Python API and crash tests (needs maturin develop first)
cargo clippy -p charms-core          # lint
```

The panic-guard test needs a build with the `test-hooks` feature: `maturin develop --release --features test-hooks`, then `pytest -k panic`. Shipped wheels do not include the hook.

The Python binding needs an interpreter (3.10 or newer) at build time. Point PyO3 at one:
`PYO3_PYTHON=.venv/bin/python cargo build --workspace`. Wheels are built by maturin, which enables the
`extension-module` feature. Without it a plain build links against libpython.

## Rules

- charms-core stays pure Rust. No PyO3 types in `charms-core`.
- No `unwrap()` or `expect()` on anything derived from user input. Return a `CharmsError`.
- No SQL. Filters are evaluated by the document store, and field names are checked against the schema
  before evaluation. Never add a code path that builds a query from user input.
- Changes to the write path need a crash test (see STORAGE.md).
- Changes that affect performance need a `bench` or `filter_probe` run recorded in BENCHMARKS.md.
- TurboVec is pinned with `=`. Upgrading it means re-running the Rust and
  Python test suites and the benchmarks.

## Releasing

1. Bump the version in `pyproject.toml`, `python/charms/__init__.py`, and both `Cargo.toml` manifests, and refresh
   `Cargo.lock` with `cargo build`. Add the release to `CHANGELOG.md`.
2. Merge it to `main` with a commit message that does **not** contain `[skip ci]`. GitHub skips every workflow for a
   push whose head commit has that marker, and a tag push counts. The release workflow then never runs.
3. Tag the merge commit as `vX.Y.Z` and push the tag. The release workflow runs the CI checks on the tagged commit,
   builds each wheel and checks that it imports, builds the sdist, and creates the GitHub release. Publishing to PyPI
   stays off until the `PYPI_PUBLISH` repository variable is `true`.

## Continuous integration

CI runs when a change lands on `main` and when a release is tagged. Pushes to a branch and pull requests do not start
it, to save minutes on the free plan. Run the checks locally before opening a pull request. Linux runs every check, and
Windows runs the tests and builds the wheel. The Node.js and browser packages are built and tested on Ubuntu in their
own jobs. The Android library is built in CI, and its device tests are run by hand. macOS is not in CI or in the release
builds: GitHub's macOS runners often do not start, and macOS is Unix, so the Linux build covers it. macOS users build
from the sdist.

Merges to `main` go through a pull request. The owner is the only account that can merge.
