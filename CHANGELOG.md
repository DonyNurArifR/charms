# Changelog

All notable changes to Charms. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the
project follows [semantic versioning](https://semver.org/). Version 1.0.0 is the first stable release; 1.1.0 is the current release.

## 1.8.1

### Fixed
- A corrupt document log is refused before the reader allocates for a frame. A frame whose length runs past the end of the file, or is above the 16 MiB payload limit, now fails with `RecoveryError` at open or during compaction. Before, the length was trusted and a large allocation could be requested first. Valid logs are unchanged.

## 1.8.0

### Added
- `vector_storage="quantized8"` for collections with `keep_vectors`: kept vectors are stored as one byte per dimension, about a quarter of the float32 size. Searches rerank with the decoded values, so the scores are approximate (each within half a step of the original). The default stays `"float32"`, which is exact. Available in Rust (`create_collection_with_storage`), Python, Node, the browser package, Swift and Kotlin. Collections written by earlier versions keep reading as before.

## 1.7.1

### Changed
- An integer written to a float field is refused when it is beyond 2^53 in magnitude, with `InvalidMetadataError`. Such an integer cannot be stored exactly as a float, and it used to be rounded without an error. Integers up to 2^53 are unchanged. Existing data is not affected.

### Fixed
- Filters that compare an integer with a float (or a float with an integer) are exact above 2^53. Before, a filter could match documents with a different value.
- On 32-bit and WebAssembly targets, a `top_k` beyond 32 bits was wrapped, and a fractional `top_k` was cut. Both are now refused.
- A refused open no longer renames legacy files. Files are renamed only after every collection has passed its checks.

## 1.7.0

### Added
- In-memory databases in Rust: `VectorDB::in_memory()`. Nothing is written to disk, and the data lasts as long as the handle. Search, filters and kept vectors behave as they do in a file database.
- WebAssembly build: the `charms-wasm` crate and the `charms-db-web` npm package (not yet published). It is an in-memory database for browsers with the same API as the Node.js package. Collections keep their vectors by default, so a browser returns the same ids and scores as the native package with kept vectors.
- Node.js package `charms-db` (npm, not yet published): a typed API over the native module. It is an ES module and needs Node.js 22.12 or later.

### Changed
- TurboVec is vendored in `third_party/turbovec` as a Charms fork. It builds for 32-bit and WebAssembly targets, and its buffer sizes are checked for overflow. The changes are listed in `third_party/turbovec/FORK.md`. File-backed databases behave as before.
- The Node.js binding and the WebAssembly binding share one JSON wire layer (`charms-wire`).

## 1.6.2

### Changed
- The Python package is published as `charms-db`, because PyPI does not allow the name `charms`. Install with `pip install charms-db`. The import is still `import charms`.

## 1.6.1

### Changed
- A repair quarantines each removed document's original vector when its collection keeps vectors, so the document can be added back exactly. The quarantine file gains an optional `vector` field per document; quarantines of other collections are unchanged, and older readers ignore the field.

## 1.6.0

### Added
- `create_collection(..., keep_vectors=True)` in Python and Rust, and `createCollectionKeepingVectors` in the Kotlin and Swift packages. A collection that keeps vectors stores each original float vector in the document log, and a search reranks its candidates by exact inner product. Scores are exact. Default is off, so existing collections and their memory use are unchanged. See `docs/API.md`, "Keeping vectors".

## 1.5.2

### Changed
- Filtered searches are faster. The index is first asked for the top results without a filter, which runs across all cores, and the matches among them are kept. The old masked search runs only when the over-fetch would be too large or finds too few matches. At 1M rows of 384 dimensions, a filter matching 10% of rows takes 0.85 ms (was 2.87 ms), and a compound filter takes 1.61 ms (was 3.84 ms). Results are the exact top-k of the index's own ranking, and the public API is unchanged.
- The iOS and macOS builds are no longer run by GitHub Actions. Apple-platform builds fail on GitHub macOS runners, so the Swift package and `Charms-ios-<version>.xcframework.zip` are built on a Mac with `ios/build-rust.sh` and attached to the release by hand.

## 1.5.1

### Fixed
- The iOS release workflow installs the macOS Rust targets. The 1.5.0 release shipped without the iOS zip from CI; it was attached from a local build of the same source.

## 1.5.0

### Added
- macOS library: `ios/Charms.xcframework` also has a native macOS slice (Apple Silicon and Intel, macOS 14 minimum). The Swift package supports macOS and iPadOS. The tests pass natively on macOS and on an iPad simulator. See `docs/IOS.md`.

## 1.4.0

### Added
- iOS library: `crates/charms-mobile` also builds for iOS, and `ios/` packages it as `Charms.xcframework` with Swift bindings. Minimum iOS 17; tested on iOS 18.5 and 26.3 simulators. See `docs/IOS.md`.

## 1.3.1

### Changed
- The Android workflows use `actions/setup-java@v5`, which runs on Node 24. No change to the library.

## 1.3.0

### Added
- Android library: `crates/charms-mobile` exposes the core through UniFFI, and `android/` builds it into an `.aar` for
  arm64-v8a and x86_64 with Kotlin bindings. Minimum Android 13 (API 33); tested on Android 16 (API 36). The `.aar` is
  attached to the GitHub release. It is not on Maven or PyPI. See `docs/ANDROID.md`.

## 1.2.0

### Added
- `charms.spells`: each feature under its charm, as a function. `accio` (search), `legilimens` (the filter builder, same as `field`), `obliviate` (delete one record), `protego` (open with `durable=True`), `aguamenti` (flush), `reparo` (repair a collection) and `episkey` (open, return the recovery report, close). Each one is a thin wrapper and raises the same errors as the call it names. Reducio has no function yet: compaction runs on its own. See `docs/SPELLS.md`.

## 1.1.0

### Changed
- Database files use the extensions `.cdocs` for the document log (`docs/<name>.cdocs`) and `.cvec` for the vector index (`vectors/<name>.cvec`). Earlier builds, including 1.0.0, wrote `.zdocs` and `.zvec`. Opening such a database renames each file to its new name, inside its own folder, and syncs the folder. The contents do not change.
- A collection that has both names is refused, and nothing is renamed. Remove the file that is not current by hand, then open again.
- A database opened by 1.1.0 has the new names. Opening it with 1.0.0 needs the files renamed back.

## 1.0.0

### Changed (breaking: rename)
- The project is renamed from Zenar to **Charms**. Names that change: the Python package and import (`import charms`), the error class (`CharmsError`), the native module (`charms._charms`), the default database folder (`./charms`, was `./zenar`), and the Rust crates (`charms-core`, `charms-python`). The old names are not kept as aliases. Older entries in this changelog keep the name they were released under.

### Added
- `Collection::set_lock_trace` and `take_lock_trace` record every exclusive hold of the collection lock: the operation,
  the wait, the hold and the filesystem time inside it (`LockEvent`). A diagnostic; off by default.
- Tests for background compaction: a swap waits for a group in flight, a row or an id deleted or re-added during a build
  keeps its state through the swap and a reopen, a rolled-back group in a build window is absent after the swap,
  reopen rules for the pending record (old and new lengths), a stale temporary log is removed on open, the old
  structure is dropped at the swap, filtered search is the same during the build and after it, and a random run with
  compactions agrees with a reference model. A Python test kills a process during a compaction and checks the reopened
  database.
- `repair_collection(path, name)` removes what opening refuses, for a closed database. It writes a quarantine first: the
  index file as it was, byte for byte, and a manifest with each removed document's text and metadata. Each repair step
  is interruption-safe, and a repeated repair finishes the job. `read_quarantine(dir)` reads a quarantine back. Both are
  available in Rust and Python (`charms.repair_collection(path, name)`, `charms.read_quarantine(dir)`), and return dicts.
- Fixed: a group of adds that was synced is now recorded as durable before it is acknowledged. Before, a corrupt length
  in that group could be read as a torn tail, and its acknowledged documents were truncated on open without an error.
  Now such an open is refused. Cost: `add_many` (and durable adds) make one extra catalog write per group; in a
  sequential benchmark of 200 batches of 50 vectors (dimension 384, release build) a batch went from 8.5 ms to 17.2 ms.

### Fixed
- If the OS refused a compaction thread, the database's next delete panicked, and the running flag stayed set. Closing
  the database then waited for a thread that did not exist, and never returned. The thread is now started with a
  spawn that reports the error: a refused thread clears the flag, and the next delete tries again. The wait on close
  gives up after five seconds when the flag is set with no thread.
- The torn tail that opening quarantines is streamed in chunks of at most 64 KiB. Before, the whole tail was read into
  one buffer, which for a length field inflated past the end of the file could be the rest of the log.
- A panic in a background compaction left its running flag set, so no later delete started another compaction. The log
  then grew without bound, and the build's temporary log stayed behind. The flag is now cleared on unwind, and the
  temporary log is removed.
- Closing a database no longer leaves its compaction thread running. A build could outlive the database, and its
  collection, and then write its temporary log into a directory that a newer open was using. The database now stops and
  waits for its build threads when it is dropped, and dropping a collection does the same before it removes the files.
  A build that is still replaying fails at its next check of the collection state.
- Each compaction build has its own temporary log name, `<name>.log.compact.<pid>-<seq>`. Opening removes every
  temporary log of a collection. Two builds, or a build and a later open, can no longer write the same file.
- A collection handle that outlives its database no longer writes on drop. Dropping it used to sync the index file
  from its old in-memory state, and a newer open's index could be overwritten by it. Its catalog write had the same
  effect: it could rewrite the whole `catalog.json` from a stale copy, which dropped a field added through the newer
  open, or wrote lengths that broke a collection recreated under the same name.
- `repair_collection` now writes its quarantine before anything else changes. Before, it settled a compaction, dropped a
  stale catalog temporary and truncated the torn tail first. The torn tail is kept in the quarantine
  (`log-tail.bin`), and the `quarantine/` directory entry is synced when it is created.
- The invalid-dimension message now states the rule that is applied: positive, and at most 16384 once rounded up to a
  multiple of 8. It said "a positive multiple of 8", which implied that 3 was refused. The check always accepted 3; only
  the message was wrong.
- `rebuild(name)` could silently drop an acknowledged write made by a concurrent `add` or `add_many`. It ran while the
  add's log was syncing with the lock released, saw the add's vectors as strays and removed them, and the add then
  returned success. The write is now queued behind the adds in flight, so the vectors of a group are never removed.
- A failed compaction no longer starts another build by itself. The check that a finished build may be due again ran after
  a failed swap too, so while the threshold stayed crossed a failing swap started a new build. It now runs only after a
  successful swap, and the next delete starts the next attempt.

### Changed
- **Opening refuses more, and may now refuse a database that opened before.** A committed document with no vector, a
  vector whose committed delete is still in the index, and orphan vectors beyond the count the catalog allows, used to be
  removed silently on open. They now fail the open with `RecoveryError`, which names the collection, the files, the counts
  and up to five ids, and changes no file. Remove them with `repair_collection`, after a backup. The most common cause is
  a delete that crashed between its index sync and its tombstone: that delete used to finish on reopen, and now refuses.
  Interrupted adds (the tail past the committed lengths) are still removed on open, as before.
- `rebuild(name)` no longer repairs. It checks the collection, and refuses any mismatch without removing anything.
- A clean close (`drop` of the database or of a collection) records the lengths it synced, so the next open counts those
  documents as committed. Before, it recorded nothing, so documents synced by a close were tail until the next flush.
- Opening now checks every collection before it changes any file, so a refused open leaves all of them as they were.
  A stale `catalog.json.tmp` is removed only after every check passes.
- Writers have preference for the state lock. A writer announces itself before it waits for the lock, and new readers
  wait at that point, so one continuous reader no longer starves writers. With one reader and a continuous writer the
  writer went from about 1 batch per second to about 116, and the background swap now runs during the load. Reader
  throughput with one writer falls, because readers wait behind writes; with eight to sixteen readers, reader
  throughput rises 13 to 25% and writer throughput falls 6 to 12%. See docs/CONCURRENCY.md and docs/BENCHMARKS.md.
- Unfiltered search over-fetches at most 64 extra candidates for uncommitted writes on its first pass, and retries with
  the full extra only when that leaves fewer than `top_k` committed results and more than 64 are pending. The collector
  buffers TurboVec allocates per search scale with `k`, so this cuts the transient allocation of concurrent search and
  write from about 94 MB to about 11 MB at 8 readers, batch 1,000 and 200,000 documents. Visibility and availability of
  results are unchanged; the approximate ranking can differ slightly under load.
- Compaction runs in the background. A build writes the live documents without the collection lock, and only the swap
  holds it, for about 20 ms at 200,000 live documents. Searches during a build keep their latency: p95 12.6 ms against
  74 ms for the blocking compaction it replaces. Peak heap during a build rises, because the old and new row tables both
  exist until the swap. Deletes made during a build stay as dead rows until the next compaction (docs/R3.md, section 14).
- Unfiltered search returns `top_k` committed results when that many exist, even while a write is between its index sync
  and its commit. Documents of a write that has not returned yet are not returned.
- A failed write to the document log poisons the collection, and so does a failed truncation after one. Before, the
  leftover bytes stayed in the log, and a later add of the same id could make the database refuse to open.
- A delete no longer turns off the shortened-file check while it runs. A crash inside a delete cannot hide a missing
  vector index.
- `RecoveryError` on open is raised before any file is truncated, and a missing document log is refused instead of
  recreated empty while the catalog says it held synced bytes.
- Compaction records its new log length and the old length in the catalog before it renames the log, and clears that record
  after the directory sync (the pending record, docs/R3.md). Opening settles an interrupted compaction by the rules in
  docs/R3.md, section 5. Catalogs without the record read and write as before. A database with a pending record opened by an
  older build would not know the record; the record exists only during a compaction.
- A failed directory sync after a catalog rename keeps the new catalog in memory and reports the error.

### Testing
- Crash tests at each compaction transition (copied directories), failure injection at each transition, a mutation check on
  the reopen rules, and catalog failure injection before and after the rename.
- Fault injection for staging: a failed `stage_puts` poisons the collection, and a reopen drops the staged documents.
- A stress test: rejected group members (repeated ids) among valid writes, under concurrent readers. Valid writes commit,
  rejected ones fail alone, and no search returns a repeated or uncommitted id.

### Documentation
- COMPACTION.md: memory of dead rows (about 105 bytes each), the reclamation options, the analysis of every stage of a swap
  and of crashes and power loss, and the Rust test plan. The background swap is not implemented.
- CONCURRENCY.md: the staging breakdown and the decision not to move validation and encoding out of the lock.
- ARCHITECTURE.md describes the metadata indexes: structures, lookup and update costs, memory, the alternatives that
  were measured and those that were not.
- STORAGE.md states that the vector index and the document log are not one transaction. It covers the order of durable
  steps, the outcome of each failure, the poisoning rule, and reconciliation on open.
- ROADMAP.md lists the open production-readiness items in priority order.
- CONCURRENCY.md describes the write lock, the measured costs, and the locking change in Phase 1.
- BENCHMARKS.md corrects the delete cost (about 25 ms, not 8 ms) and adds the concurrency and write-cost measurements.

### Performance
- Compaction reads the log once, from the front, instead of one read per live row. A compacting delete batch at a million
  rows falls from about 260 ms to about 130 ms, and the compaction in `DocStore::compact` from about 370 ms to about 190 ms
  (the reopen replay is most of the rest). The file format is unchanged.
- A write syncs its document log with the collection lock released. The index is still synced under the lock. With
  8 readers and one continuous writer, search throughput rises from about 700 to about 6,200 per second, and p99 falls
  from about 30 ms to about 6 ms. Single-writer write costs are unchanged within noise.
- Writes from several threads to one collection share syncs (group commit). Writes queue; a leader syncs the queued
  writes as one group, with one index sync and one log sync. Writes alone, four writers reach about 420 batches per second,
  against about 130 before, and about 3.2 times the Phase 1 build. With 8 readers, search throughput at four writers
  falls to about 2,600 per second, against about 5,900 for Phase 1: group commit trades reader throughput for writer
  throughput. See BENCHMARKS.md, "Readers and writers".
- A group's failure rolls back the whole group, and every write in it gets the error. A write the group rejects on its own
  (a duplicate id, a bad vector) gets its own error, and the others commit.
- Writes to one collection are queued (no per-collection writer gate). Readers do not take the queue.
- A failed re-sync of the index during a rollback poisons the collection, as a failed truncation already did. Before, the
  disk could hold vectors that the log did not have, and the collection stayed usable.
- `Collection::write_stats` (Rust API) returns counters for group sizes, lock holds, and readers' waits for the state lock.
  It is a diagnostic and is not in the Python API.


## 0.2.0

First release since 0.1.1. It changes the on-disk format, so databases written by 0.1.x cannot be opened and must
be recreated. Breaking changes are listed first.

### Breaking
- Database files have new names: `docs/<name>.zdocs` and `vectors/<name>.zvec`. The catalog format is version 3.
- A collection handle raises `CollectionClosedError` after its database is closed or its collection is dropped.
  It used to write, and the write was lost on reopen.
- A metadata value of `None` is an absent field, not an error.
- `top_k` is no longer capped at 1000.

### Highlights
- Metadata fields are unlimited, and a new field name extends the schema.
- Unfiltered search is about 3x faster, with TurboVec 1.1.2.
- Field codes are stored only for rows that have the field, so wide schemas use far less memory.
- Batches write the catalog once, not per sync.
- Agent tool schemas are checked against the parser, and nested filters are typed.

Release 0.1.2 was tagged but never released; its changes are included here.

### Changed
- Database files have the project's own extensions, so they are not mistaken for logs: `docs/<name>.zdocs` (document store)
  and `vectors/<name>.zvec` (vector index). The catalog format is version 3. A database with the old names is refused
  with the usual message; create a new one.
- A batch writes the catalog once, at flush or close, not at every sync. A 50-document `add_many` took 16 ms; it now takes
  9 ms on macOS, where a full flush is the main cost. Deletes still record their lengths at once.
- Less memory per document. The per-field presence list held the same rows as the codes list, so it is gone. A million
  documents with three metadata fields open in 206 MB, down from 225 MB. The file format is unchanged.
- The agent `where` schema is the one the parser checks, at every level of `and`, `or` and `not` (they referred only to
  "an object" before). It is shared under `$defs`, so nested filters cost no extra size. A tool name must be 1 to 64
  letters, digits, `_` or `-`.
- The catalog format is version 2. Version 2 also marks the record format with 32-bit field counts. A database from an
  earlier release is refused with a message that says so, instead of being misread. No database has been released to
  PyPI. Releases 0.1.1 and 0.1.2 on GitHub wrote version 1, and they cannot be read by this version.
- A metadata field name the schema lacks extends the schema, with the type of its first value. Before, it was
  rejected after the first insert. A field keeps its type; a value of another type is still rejected.
- `VectorDB()` with no path uses `./charms`, created if missing. An explicit path is used as given.
- Metadata fields per collection are not limited. The per-document field count is stored as 32 bits, not 16. Records
  written before this change cannot be read; no database has been released to PyPI, so none exist outside development.
- TurboVec is 1.1.2 (was 1.0.0). Unfiltered search is about 3x faster at 1M rows. The vector index file format is the same as 1.0.0, and it gives the same answers.
- `top_k` is no longer capped at 1000. A result is at most the number of matching documents.

### Fixed
- numpy scalars (`int64`, `bool_`) are accepted as metadata values. A `None` metadata value is treated as an
  absent field, not rejected.
- The per-document field count is 32 bits (it was 16, and truncated silently above 65,535 fields).
- Each indexed field stores a code only for the rows that have it. A collection with thousands of fields used to cost
  fields times documents times 4 bytes: 877 MB for 5,000 fields and 20,000 documents. It is now 54 MB. A typical
  three-field collection at 1M rows is unchanged in peak memory, and compound search there is about 0.9 ms slower.
- A collection handle can no longer write after its database is closed or its collection is dropped. Such a write
  looked successful and was lost on reopen. It now raises `CollectionClosedError`.
- A filter that compares with NaN is refused with `InvalidFilterError`. `field < NaN` used to match every document.
- A two-dimensional numpy array is refused as a vector. It used to be flattened and accepted.
- A non-object `scope` names the scope argument in its error, not `where`.

## 0.1.2

Tagged only. Never released; see 0.2.0.

### Fixed
- A database whose document log or vector index was emptied, deleted or truncated outside Charms now fails to open
  with `RecoveryError`. Before, it opened with fewer documents and no error.
- Deletes no longer leave a database that refuses to open after a crash in the middle of the delete.

### Added
- Tests for each kind of shortened file, for named errors on bad inputs, and for concurrent writers and readers.

## 0.1.1

Released on GitHub. Not yet on PyPI.

### Fixed
- An out-of-range dimension argument raises `InvalidArgumentError`. It raised `DimensionMismatchError`, which is for
  vectors whose length differs from the collection's dimension.

### Changed
- CI does not run for changes that touch only documentation or Markdown.

## 0.1.0

First release. Released on GitHub. Not yet on PyPI.

- Collections with vector search (TurboVec) and a document log for typed metadata.
- Filters on typed fields with SQL NULL and three-valued logic, tenant isolation, and scoped agent tools
  (`describe`, `find_values`, `retrieve`, `tool_spec`).
- Atomic `add_many` and `delete_many`, `flush()`, `durable=True`, crash recovery and reconciliation on open.
- Python bindings for 3.10 and later, with wheels for Linux, macOS and Windows, and an sdist.
