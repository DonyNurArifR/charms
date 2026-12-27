# Charms V1 roadmap

Source of truth for what V1 must contain, and what is still open. Status lines are backed by
[V1_PROGRESS.md](V1_PROGRESS.md) and the release gates in [V1_RELEASE_CHECKLIST.md](V1_RELEASE_CHECKLIST.md).
Baseline audited at commit 307ceab (version 0.2.0).

## Phase A: baseline and documentation accuracy
- A1. Triage the uncommitted benchmark work on `bench/suite`. Keep it out of release commits.
- A2. Run the full local gate: `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test --locked`,
  Python tests, ruff, mypy, `maturin build`, `cargo deny`, `cargo audit`.
- A3. Correct stale documentation: README test counts, and the top-level design spec and development plan,
  which still describe Stoolap and SQL. Mark them as superseded where they conflict with docs/ARCHITECTURE.md.

## Phase B: correctness and reliability gates
- B1. Recovery policy for unexplained orphans in committed units. Current behaviour silently removes a document
  when an id in an older committed unit is corrupted, and the only trace is `recovery_report`. Decision needed
  from the owner (recommended: fail closed, explicit repair writes a quarantine file first).
- B2. Swapped ids inside a valid unit are not detected. This needs a per-row check, which is a format change.
  Decision needed from the owner.
- B3. Write-path memory transient: 121.6 MB peak heap at 200k documents with concurrent writers and readers
  (docs/ROADMAP.md item 1). Attribute, then reduce.
- B4. Power-loss behaviour: process-level kill tests exist. Hardware testing is not done. Either test it or
  state the limit explicitly in the release notes.

## Phase C: platform gates
- C1. Run CI on the release-candidate branch on Ubuntu, macOS and Windows. Windows has never run this branch's code.
- C2. Intel macOS wheel: built, never run. Run it on `macos-15-intel` (manual workflow exists) or state that it
  is unsupported for V1.

## Phase D: scale
- D1. Open time grows linearly with the document log (0.44 s at 1M rows). Decide whether a persisted index is
  required for V1, or document the limit.
- D2. Realistic workloads: 100k+ documents with 2 to 5 times as many chunks. Measure shipped code only.

## Phase E: release
- E1. Changelog, version decision (0.x or 1.0), release notes. Tag and publish only with explicit owner approval.
- E2. PyPI publishing uses trusted publishing (`release.yml`, `pypi` environment, gated by `PYPI_PUBLISH`). The PyPI registration and the environment reviewer are not visible from the repository.

## Scope decisions the owner must make
1. Version number and whether V1 is a breaking 1.0.
2. Whether single-process operation is acceptable for V1 (ROADMAP item 5).
3. Whether the absence of in-place metadata update is acceptable for V1 (ROADMAP item 10).
4. Whether the uncommitted benchmark tooling is part of the release branch. Recommended: no.
5. Whether CI runs on the release branch before merge (needed for the Windows gate).
