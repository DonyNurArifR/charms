# Roadmap

Open work toward a production release, in priority order. Each item says what is known from measurement and what is
not. Items marked done are verified in the code and the test suite; the tests are named in STORAGE.md.

## Done in the consistency review

- Metadata indexes documented against the code, with the alternatives that were measured and the ones that were not
  (ARCHITECTURE.md, "Metadata indexes").
- Cross-file consistency documented: operation order, failure outcomes, reopen guarantees (STORAGE.md,
  "Consistency across the two files").
- Failure paths tested with real index-write failures, not only by setting the poison flag.
- Measured the write lock: which operations hold it, for how long, and which of its steps is I/O (BENCHMARKS.md,
  "Concurrency and write cost"; docs/CONCURRENCY.md). Added the `concurrent_bench`, `write_breakdown`, `write_cost` and
  `delta_scan` examples.
- Phase 1 of the concurrency proposal: log sync moved outside the collection lock, behind a per-collection writer gate.
  Continuous-writer search throughput with 8 readers rose from about 700 to about 6,200 per second (median of three
  runs). p99 fell from about 30 ms to about 6 ms. Search returns `top_k` committed results when that many exist (over-fetch for uncommitted
  vectors). Regression tests cover window searches, injected log-sync failures, and concurrent inserts and searches
  (docs/CONCURRENCY.md, BENCHMARKS.md).
- Audit of the write path (CONCURRENCY.md, "Audit"): a failed index re-sync during rollback now poisons the collection. New
  regression tests cover pending documents, acknowledgement after the log sync, a crash between a group's index sync and
  log sync, a torn group log, and concurrent acknowledged writes and deletes.
- Group commit for concurrent writers. Writes queue; a leader syncs a group with one index sync and one log sync. Writes alone, two
  and four writers reach 1.8 and 3.2 times the Phase 1 rate. A bounded
  linger lets writers share a group. A failed group rolls back every member (docs/CONCURRENCY.md, "Group commit").
- Fixed: a failed truncation was ignored, so the failed write's bytes stayed in the log, and a later add of the same id
  made the database refuse to open ("duplicate live id"). A failed log write, or a failed truncation after one, now poisons the collection.
- Fixed: a log that was shorter than its last sync was truncated before the shortened-file check, so a refused open
  changed the file. The check now runs before any truncation.
- Fixed: a missing document log was recreated empty on open. It is now refused while the catalog says it held synced
  bytes.
- Fixed: a crash inside a delete zeroed the recorded lengths, which turned off the shortened-file check. A delete now
  lowers the recorded lengths by what it can remove, so a missing vector index is still refused after such a crash.

## Open, in priority order

0. **Writer starvation: addressed by writer-preference admission (docs/CONCURRENCY.md, "Writer admission").** A continuous
   reader no longer keeps a writer waiting for seconds. The trade-off is measured in docs/BENCHMARKS.md: a single reader's
   throughput falls with a continuous writer, and writer throughput falls 6 to 12% with eight to sixteen readers. Reducing
   the stage hold (which includes the index sync) is the next lever, and it is not started.
1. **Concurrent write-path memory spike: closed.** With a writer and eight readers at once, the peak heap rose by
   121.6 MB above base at 200,000 documents in a 5 s window (the figure in docs/BENCHMARKS.md, the paragraph on the write-path spike).
   The cause was unfiltered search: it asked TurboVec for `top_k` plus every pending row, and TurboVec sizes its collectors
   by k. Fixed on main by the over-fetch cap in `collection.rs` (`SEARCH_OVERFETCH_CAP` = 64, with a retry only when the
   first pass lacks committed results; squash commit 307ceab, PR #20). Measured with the same probe: +122.8 MB before the
   cap (commits a3c17ff to 27535e5), +35.0 MB on main.
2. **Windows directory sync is not performed.** CI has a Windows job (`.github/workflows/ci.yml`, `windows`). It runs on
   pushes to `main` and on release tags, not on pull requests or branch pushes. Directory sync is not performed on Windows
   (`sync_parent`), so the Windows job does not check it.
3. **Background compaction: implemented (R3, stages 1 and 2, verified in section 15 of `docs/R3.md`).** The build runs
   without the lock, and the swap holds it for about 22 to 25 ms at 200,000 live documents, 23 ms of it filesystem time.
   The old row table is freed outside the lock. Open: the peak heap during a build is about 166 MB against 74 MB, of which
   the write-path transient (item 1) is most; power loss is not tested on hardware; mapping items 4, 10 and 19 are
   partial.
0. **Staging under the index lock: investigated, not implemented.** Validation and encoding are about 0.1 ms per batch of
   about 5 ms of a four-writer group's exclusive time. Moving them out would gain less than the run-to-run noise
   (docs/CONCURRENCY.md, "Staging outside the state lock"). The index sync is most of the hold, and it needs a TurboVec change.

1d. **Memory retained per document, and growth with window length (open).** Retained heap grows by about 140 to 200 bytes
   per document written (dimension 64). A transient above that grows with the window: about 8 MB
   over a 5 s window and about 25 MB over 20 s, against the same write rate. Reducing retained bytes per document would be a
   design change; the transient is mostly `realloc` growth in the vector index and the document rows. Not started.
   (docs/BENCHMARKS.md, the paragraph on the write-path spike.)
1b. **Index sync holds the write lock.** About 3.9 ms per batch. TurboVec syncs from its in-memory state with `&mut self`,
   so this needs an engine change to move out (docs/CONCURRENCY.md, open item 3).
1c. **Deletes write the catalog twice under the lock.** About 17 ms of a 24 ms delete. Exact refusal is kept by decision,
   so this stays as it is (docs/CONCURRENCY.md, open item 2).
2. **Open time grows with the log.** 0.44 s at 1M rows, and linear in the log. A persisted index or checkpoint would avoid
   the replay, and it would need its own recovery rules. Not started.
3. **Power-loss behaviour is not tested on hardware.** The process-level crash tests and the byte-level torn-record tests
   pass. Real power loss needs a test rig.
4. **Two id maps.** Charms's `by_id` and TurboVec's id map together cost about 70 MB per 1M documents. Removing one needs a
   TurboVec change.
5. **Single process only.** A second process gets `DatabaseLockedError`. A server process would remove that limit.
6. **Intel macOS wheel: cross-built, not run.** The x86_64 wheel builds here (tag `macosx_10_12_x86_64`, the native module is
   an x86_64 Mach-O). This Mac has no Rosetta, so the wheel cannot be run. Running it needs Rosetta installed.
7. **Agent tools have not been run against a hosted model.** Local-model behaviour is documented in API.md.
8. **PyPI publishing uses trusted publishing.** `release.yml` publishes without a password, in the `pypi` environment, only
   when the `PYPI_PUBLISH` repository variable is `true`. The trusted-publisher registration on PyPI and the environment's
   reviewer settings are not visible from this repository.
9. **Per-component memory breakdown** is not measured. The index split in ARCHITECTURE.md is computed from struct sizes.
10. **No in-place metadata update.** A changed document is deleted and added again. Adding an update would need its own
    consistency rules.
