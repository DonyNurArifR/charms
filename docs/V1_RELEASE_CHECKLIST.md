# Zenar V1 release checklist

Each gate is checked only with recorded evidence in [V1_PROGRESS.md](V1_PROGRESS.md). "Not run" is not "passed".

## Build and quality
- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --locked --workspace --all-targets -- -D warnings`
- [ ] `cargo test --locked -p zenar-core` (unit and integration)
- [ ] Python tests `pytest -q tests` on a fresh venv with a freshly built extension
- [ ] ruff and mypy configured and passing (config status: to be recorded)
- [ ] `maturin build --release --locked` for each supported platform
- [ ] `cargo deny check` and `cargo audit`

## Correctness and reliability
- [ ] Recovery policy decided and implemented for unexplained orphans in committed units
- [ ] Swapped-id behaviour decided (detected, or documented as a limit)
- [ ] Restart and reopen tests pass after every change to storage
- [ ] Crash tests (kill -9 and byte-level torn records) pass
- [ ] Concurrency tests pass; lock ordering reviewed by the reviewer
- [ ] Power-loss behaviour tested on hardware, or limit stated in release notes

## Platforms
- [ ] Ubuntu, macOS and Windows CI green on the release-candidate branch
- [ ] Intel macOS wheel run, or stated as unsupported

## Scale and performance
- [ ] 100k+ documents with 2 to 5x chunks measured on shipped code, with hardware and method recorded
- [ ] Open time at that scale recorded and accepted or addressed
- [ ] No regression against the previous measured baseline (docs/BENCHMARKS.md)

## Packaging and installation
- [ ] Clean-venv install from the built wheel, then a smoke test (create, add, search, reopen, filter)
- [ ] Version consistent across Cargo.toml files and pyproject.toml
- [ ] CHANGELOG `Unreleased` moved to the new version

## Documentation
- [ ] README test counts and status match the actual results
- [ ] Top-level design spec and development plan marked superseded where they conflict with the code
- [ ] Documented examples run (docs/index.md, README usage)

## Review and sign-off
- [ ] Independent reviewer read the final diff and listed no open critical or high findings
- [ ] Owner has approved the release (tag, publish). Not performed by the team.

## Status as of cycle 3 (2026-11-07)
- [x] fmt and clippy clean (integration head)
- [x] Rust tests, debug and release (178 + 28 on the integration head)
- [~] Python tests: default and test-hooks pass; Ruff does NOT pass (PYI041 remains, left deliberately)
- [x] maturin build: built from the integration worktree (local). Multi-platform wheels: not run locally.
- [x] cargo deny: pass with warnings. cargo audit 0.22.2: no vulnerabilities; one allowed warning (paste, unmaintained)
- [~] Recovery: fail closed implemented and reviewed. Open owner decisions: H2 (acknowledged adds after the last flush), M2 (swapped ids), M1 Python repair exposure
- [x] F3, F4, L2, H1, L1, M1 (compaction and shutdown): fixed and reviewed
- [x] Concurrency: reconcile queue fix reviewed (REV1 F1, REV4, REV7)
- [ ] Power-loss on hardware: not done (needs a test rig)
- [ ] Windows and Intel macOS CI on the release-candidate branch: not run; needs a push (owner approval)
- [x] Release workflow gated on ci.yml, version check covers both Cargo manifests, tag must be on main. GitHub-only checks: the reusable call, the ancestor check, environment approvals (see the workflow comment)
- [ ] Scale: 100k+ documents with 2 to 5x chunks on shipped code: not run in this cycle
- [x] ARCHITECTURE.md matches the implementation (cb37b2b, 7f92eb6)
- [ ] CHANGELOG moved from Unreleased to a dated version: waits for the version decision
- [ ] Owner has approved the release: not performed
