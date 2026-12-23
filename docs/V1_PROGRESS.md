# Charms V1 progress

Living log. Updated at each milestone. Each entry records the evidence, not the claim.

## Current milestone
Phase A (baseline and documentation accuracy).

## Team (Herdr workspace w6)
| Role | Agent | Pane | Worktree / scope |
|---|---|---|---|
| Orchestrator | charms_orchestrator | w6:p1 | docs, integration, decisions; shared checkout |
| Rust worker | charms_rust_worker | w6:p2 | `v1/rust-gate` worktree; lint and format fixes only |
| Python worker | charms_python_worker | w6:p3 | `v1/python-gate` worktree; lint, types, tests |
| Reviewer | charms_reviewer | w6:p4 | read-only, shared checkout |

## Baseline (measured, commit 307ceab)
- `cargo test --locked -p charms-core`: 136 unit passed, 28 integration passed, 2 ignored.
- `pytest -q tests` on the existing `.venv` build: 108 passed, 1 skipped. The extension was not rebuilt, so
  its freshness against source is not verified.
- Not yet run: fmt, clippy, ruff, mypy, maturin build, cargo deny, cargo audit, Windows, Intel macOS.

## Active tasks
| ID | Task | Owner | State |
|---|---|---|---|
| R1 | fmt and clippy clean, tests pass, no behaviour change | charms_rust_worker | assigned |
| P1 | fresh venv, extension build, pytest, ruff, mypy | charms_python_worker | assigned |
| REV1 | independent verification of the audit | charms_reviewer | assigned |
| A1 | triage uncommitted benchmark work on bench/suite | orchestrator | not started |

## Completed
- Repository audit (read-only): git state, docs, roadmap, CI, baseline tests. Recorded in V1_ROADMAP.md.

## Findings carried from prior investigation
- Unexplained corrupted id in an older committed unit silently deletes a document on open
  (round4/REPORT-recovery-safety.md, scenario 1).
- Swapped ids inside a valid unit open with no report and change search results (round4/swap-control-log.txt).
- Background tooling and the streaming loader prototype live in the fork and the benchmark archive, not in the
  release tree.

## Decisions taken
- Worktrees from `main` for all writers, so the owner's uncommitted work is not touched.
- No commits, pushes, tags or publishes without owner approval.

## Remaining blockers
- Owner decisions listed in V1_ROADMAP.md, "Scope decisions".
- Windows and Intel macOS need CI or hardware not available to the team.
- Power-loss hardware testing needs a test rig.

## Update: first worker cycle (2026-11-07)

### Results
- R1 (Rust gate, worktree v1/rust-gate): `cargo fmt --check` clean. `cargo clippy --locked --workspace --all-targets -- -D warnings` clean with no code change. `cargo test --locked -p charms-core`: 136 unit passed, 28 integration passed. Note: the worker reports 1 ignored where the orchestrator's baseline showed 2; not yet reconciled. The default python3 is 3.9, so PYO3_PYTHON=/opt/homebrew/bin/python3.12 was needed for cargo.
- P1 (Python gate, worktree v1/python-gate): pytest reported 107 passed, 2 skipped (orchestrator baseline 108 / 1; under reconciliation in P2). ruff default rules: 36 findings, 6 remaining after lint fixes. mypy on python/charms: no issues. stubtest: passes. No ruff or mypy config exists in pyproject.toml, and CI runs only stubtest.
- REV1 (independent review, read-only): eight findings. One HIGH, one MEDIUM, two LOW-MEDIUM or LOW from the compaction thread, and docs items.

### Findings and status
| ID | Severity | Summary | Status |
|---|---|---|---|
| F1 | HIGH | reconcile()/rebuild() bypass the write queue; in an add's log-sync window they remove that group's vectors, so an acknowledged write is silently lost | confirmed by orchestrator reading collection.rs; regression test and fix assigned to R2 |
| F2 | MEDIUM | reconcile deletes any live document whose vector is missing, regardless of log position | owner decision (recovery policy) |
| F3 | LOW-MEDIUM | a panic in the compaction thread leaves `running = true`, so compaction never restarts until reopen | not assigned yet |
| F4 | LOW | compaction thread can outlive its VectorDB; harm is a failed compaction on a new handle | not assigned yet |
| F5 | LOW | group-commit waiters wake only after the whole group | document only |
| F6 | LOW | stale dimension error text ("multiple of 8, at most 16384") | not assigned yet |
| F7 | LOW | ARCHITECTURE.md "Metadata schema rules" and CONCURRENCY.md lock table are stale | not assigned yet |
| F8 | LOW | Windows sync_parent is a no-op | known gap; Windows gate |

### Additional release-gate items from the reviewer (to add to V1_RELEASE_CHECKLIST.md)
- release.yml is not gated on ci.yml; a tag can ship without a green CI run.
- release.yml's version check does not include charms-core's Cargo.toml.
- CHANGELOG "Unreleased" must become a dated version section before tagging.
- The Python crate is built on stable only; MSRV 1.89 is tested only on charms-core.
- Docs-only commits skip CI through paths-ignore; the Sphinx build runs only on main.
- CI runs Rust tests in debug only; release-mode concurrency behaviour is not exercised.

### Reversals and corrections
- The audit said the three manifests read 0.2.0. Confirmed for Cargo.toml (core and python) and pyproject.toml. Not yet checked against the release.yml gate.

### Cycle 2: F1 fixed and integrated (2026-11-07)

Branches (local only; nothing pushed): `v1/rust-gate` (85ababc), `v1/python-gate` (540ee74), `v1/integration`
(2d2f8bf, fab246f, e150646, 7a75cc8 on top of 307ceab). Integration commits are cherry-picks; patch IDs match the originals.

| ID | Result | Evidence |
|---|---|---|
| F1 (HIGH) | FIXED. `reconcile()` is queued as `Op::Reconcile`; open reconciles directly. | The regression test `reconcile_in_window_keeps_the_pending_group` fails before the fix (`is_clean()` assertion) and passes after. On the integration branch: `cargo test --locked -p charms-core` 137 passed, 1 ignored; `--release` the same; 28 integration passed. Reviewer REV2: no blocking findings; the test-robustness item (R1) was fixed. |
| F2 (MEDIUM) | OPEN, owner decision | Recovery policy for unexplained orphans. Not changed. |
| F3, F4 | OPEN, not assigned | Compaction thread panic and lifetime. |
| F6 | OPEN | Stale dimension error text in error.rs. |
| F7 | PARTLY FIXED | CONCURRENCY.md reconcile row and STORAGE/API rebuild text fixed. ARCHITECTURE.md "Metadata schema rules" still stale. |
| Stub defaults | FIXED with a documented trade-off | `search(top_k)` and `create_collection(bit_width)` stubs now declare runtime defaults 10 and 4. The two methods are in `tests/stubtest_allowlist.txt`, because PyO3 reports `None`. The allowlist is per object, so it also hides other mismatches on those two methods. Clean fix: change the PyO3 signature defaults (owner call). |
| API.md wording | FIXED | Truncated-file error wording and describe-cost bound (16 scopes). |

### Test-count reconciliation
- Python: default build 108 passed, 1 skipped (matches the baseline). `--features test-hooks` build 109 passed, 0 skipped. The earlier P1 result of 107 passed, 2 skipped came from a venv without `jsonschema`, which skipped the agent-schema tests.
- Rust: the orchestrator's baseline on the main checkout showed 2 ignored. The clean worktrees show 1 ignored. The extra ignored test comes from the uncommitted benchmark work on `bench/suite`. The release gate must use clean trees.

### Gates on v1/integration (run in the worktree)
- `cargo fmt --all -- --check`: pass.
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: pass, 0 warnings.
- `cargo test --locked -p charms-core` (debug and release): pass.
- `cargo deny check`: pass (4 warnings: 3 license-not-encountered, 1 duplicate `syn`).
- `cargo audit`: NOT RUN. Not installed; not installed by the team without approval.
- `cargo check --locked -p charms-python`: pass.
- Python on the extension built from the integration worktree: default 108/1; test-hooks 109/0; `mypy python/charms`: pass; `mypy.stubtest`: pass with the allowlist.
- `ruff check python tests`: 30 findings, not enforced by any config (no ruff config exists; CI does not run ruff). Remaining: stub PYI020/UP037 (quoted self-references), PYI041, RUF022; tests BLE001 (3, intentional), PLW0177 (3, intentional NaN tests).

### Not done
- Windows and Intel macOS CI: require pushing the branch to GitHub, which needs owner approval. Blocked.
- Power-loss hardware testing: needs a rig. Blocked.
- F2 recovery policy and the V1 version number: owner decisions.
- Benchmarks at 20k to 100k+ with 2 to 5x chunks: not started. Large-dataset validation is still outstanding.
- Release workflow gating and version-check gaps (listed above): not started.
- The untracked docs/V1_*.md files are in the owner's `bench/suite` checkout and are not committed. They need to move to the release branch with the integration commits, which needs an owner decision.

## Cycle 3: decisions applied and blockers resolved (2026-11-07)

Integration branch `v1/integration`, local only. Nothing pushed, tagged, released or merged.

### Decisions
- Decision 1, orphan recovery (fail closed): implemented in cca8786 and reviewed. Refused opens leave files unchanged; explicit repair writes a quarantine first. **Still open, owner decision:** acknowledged adds after the last flush count as tail (H2), and swapped ids are not detected (M2). See "Owner decisions" below.
- Decision 2, PyO3 signatures: implemented in 0d81dcf. Runtime text signatures show the real defaults (10 and 4). Explicit None still works. Both stubtest allowlist entries removed.
- Decision 3, push and remote CI: not done. Waiting for your authorization.
- Decision 4, version: recommendation below. No version applied.

### Release-blocking findings from earlier cycles, now resolved
| ID | Severity (final) | Result | Commit |
|---|---|---|---|
| F1 reconcile races an add's log sync | HIGH | fixed and reviewed (REV2, REV4: no HIGH or MEDIUM remaining) | 2d2f8bf |
| F3 panic wedges compaction (`running` stays true) | LOW-MEDIUM | fixed with a guard; reviewer confirmed | bc3f435, e07cfbe |
| F4 stale build overwrites the new instance's temporary log | HIGH (raised from MEDIUM by the orchestrator) | fixed: unique temp names, drop waits for the build thread; reproduced by the reviewer, who confirmed loss of acknowledged writes and wrong documents before the fix | bc3f435 |
| L2 stale handle syncs or writes after close | LOW | fixed | bc3f435 |
| H1 stale handle rewrites catalog.json (regression from the recovery change) | HIGH | fixed: closed or poisoned handles write nothing in Drop | bc3f435 |
| L1 repair order: quarantine written after destructive steps; root not synced | LOW | fixed; torn tail streamed in bounded chunks | bc3f435, e07cfbe |
| M1 thread-spawn failure leaves shutdown waiting forever | LOW to MEDIUM | fixed: spawn error clears the flag; shutdown wait bounded | e07cfbe |
| F6 stale dimension message | LOW | fixed; test checks the message against the rule | 39db320 |
| F7 ARCHITECTURE.md stale | LOW | rewritten against the code | cb37b2b, 7f92eb6 |
| Release gating: release not gated on CI | release blocker | reusable CI gate, version check covers charms-core, tagged commit must be on main | c2b56da |

### Gates on the final head (v1/integration, 4b0712b)
- `cargo fmt --all -- --check`: pass. `cargo clippy --locked --workspace --all-targets -- -D warnings`: pass.
- `cargo test --locked -p charms-core`: 178 passed, 3 ignored (the two R1 scratch tests, owner decision, and one existing benchmark); 28 integration passed. Release build: same counts.
- `cargo audit` (0.22.2, Homebrew): no vulnerabilities in the lockfile. One allowed warning: unmaintained `paste` 1.0.15 (RUSTSEC-2024-0436).
- `cargo deny check`: pass with 4 warnings (3 license-not-encountered, 1 duplicate `syn`) from the earlier run; re-run pending on the final head.
- Python on the extension built from the integrated head: default build 129 passed, 1 skipped, 1 xfailed; `--features test-hooks` 130 passed. mypy and stubtest pass.
- Ruff: 1 finding (PYI041 in the stub, `int | float` to `float`), left deliberately because it would change the spelled type. **Ruff does not pass.**

### Known limits and the tests that record them
- Swapped ids inside a valid committed unit: open succeeds, the wrong vector is served. Tests record this (`swapped_ids_in_an_older_unit_are_not_detected`, `swapped_ids_in_the_newest_unit_are_not_detected`).
- `rebuild()` checks only in-memory state. Deleting a file while the database is open is not detected. The Python test for this is an xfail (`test_rebuild_on_damaged_collection_refuses_and_leaves_files`).
- Python cannot run repair. The refusal message says to run `repair_collection`, which is Rust only.
- A crash between a delete's index sync and its tombstone refuses to open until repair. Before, it finished the delete on reopen.
- Shutdown is bounded by one snapshot write plus one replay for a large collection. Estimate from the code: about 100 ms at 200,000 live documents, from BENCHMARKS.md.

### Owner decisions required before V1
1. **H2, acknowledged adds after the last flush (HIGH).** The committed boundary is recorded only by flush, delete, swap and clean close, so acknowledged adds in between count as tail. A corrupted length can then silently truncate later acknowledged writes (scratch tests `r1_*`, kept as `#[ignore]`). Options:
   - (a) Record the durable lengths after every acknowledged sync group. No format change. Costs one catalog write per group; must be measured against group-commit throughput. **Recommended.**
   - (b) Append a commit marker frame in each group's log sync. Format change with migration.
2. **M2, swapped ids (MEDIUM).** Closing it needs a per-document digest of the stored code, checked on open. That is a format change with migration, and the reviewer could not verify that TurboVec exposes the row codes needed. Options: accept as a documented V1 limit, or make the format change.
3. **M1 (Python), repair exposure (MEDIUM).** Expose `repair_collection` and `read_quarantine` in Python as explicit calls, or reword the refusal message for Python. Exposing it matches the approved opt-in design.

### Version recommendation (decision 4; not applied)
- Evidence: tags v0.1.0, v0.1.1, v0.1.2 (patch releases for fixes), v0.2.0 (minor, format change to v3). CHANGELOG states semantic versioning while pre-1.0.
- The unreleased work changes what users see: a database that opened before can now refuse (fail-closed recovery), `rebuild()` now refuses instead of repairing, and writes wait for pending readers. Under the project's own pre-1.0 convention, that is a minor bump: **0.3.0**.
- Decision (2026-12-23): the first stable release is **1.0.0**, per the owner. H2 is fixed. M2 is a documented V1 limit. Power-loss is still untested on hardware; that is an accepted, documented risk for 1.0.0, not a closed item. Windows and Intel macOS CI have run on this code.
- A version bump must change pyproject.toml, python/charms/__init__.py, crates/charms-python/Cargo.toml and crates/charms-core/Cargo.toml. The release workflow now checks all four match the tag.
