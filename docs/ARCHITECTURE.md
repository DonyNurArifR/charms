# Architecture

This document describes the code on the `v1` branch. Where a behaviour is still being changed for V1, the section says so.
Measurements are in BENCHMARKS.md; the on-disk layout and durability rules are in STORAGE.md.

## Crates and packages

- **charms-core** (pure Rust, no PyO3): `VectorDB`, `Collection`, the document store, the catalog, the filter AST and
  its validation, names, errors, and the vector-index wrapper (`storage.rs`).
- **charms-python** (PyO3, extension `charms._charms`): Python classes, exception mapping, GIL release, panic guard.
  Built by maturin.
- **python/charms**: a thin package that re-exports the extension and adds the type stubs.

## Components

| Component | Module | Holds | Persistence |
|---|---|---|---|
| Vector index | `storage.rs` (TurboVec) | one vector per internal row, keyed by id | `vectors/<name>.cvec`, synced at sync points |
| Document store | `docstore.rs` | text, metadata and the in-memory indexes for each id | `docs/<name>.cdocs`, append-only log |
| Catalog | `catalog.rs` | collection config, schema, and the durable lengths of the two files above | `catalog.json`, replaced atomically |
| Collection | `collection.rs` | the write, read, reconcile and compaction protocol across the three | none of its own (orchestration) |
| Database | `database.rs` | the directory, the `LOCK` file, the set of collections, open-time recovery | the directory layout |

TurboVec is a compressed vector index. Scores are inner products with quantized vectors, so a score is approximate. It
keeps vectors in fixed-size blocks; removing a vector swaps the last slot into its place, so slot numbers are not stable
across removals. Charms never relies on a slot number: it maps ids to slots through TurboVec.

## Why a document store, not a database

The metadata engine went through three versions:

1. **Stoolap 0.4.** Its primary-key index was not used by `IN` lists after a reopen, so every search after a restart
   scanned the table. Ingest was fast, but `Full` durability cost 600x in ingest speed.
2. **SQLite (rusqlite).** Reopen behaviour was fine, and durability could be checkpointed for `flush()`. Filtered search
   still read one table row per candidate. Ingest with indexed fields was 0.030 ms/row.
3. **Charms document store (current).** The filter evaluates against per-field indexes held in memory. Documents are read
   from the log by offset. Ingest is 0.011 ms/row. Selective and broad filters are both faster than on SQLite
   (BENCHMARKS.md).

The costs of the current design are real and are listed under "Tradeoffs" below.

### Tradeoffs against a general database

- The indexes are in memory. Open time grows with the number of rows (0.44 s for 1M rows, about 0.3 s of it the log
  replay). Memory grows with the number of distinct metadata values and rows.
- There is no query language. Only the `Filter` AST is supported, and Charms's own code evaluates it. That code is
  checked against an independent reference (`indexed_evaluation_matches_reference_three_valued_logic`).
- Durability and recovery are Charms's own (STORAGE.md). They are tested with torn tails, orphans, and `kill -9`. They
  have not been checked on real power loss.

## Storage engine on disk

A database is a directory:

- `LOCK`: held for the life of the handle. A second process that opens the directory gets `DatabaseLockedError`.
- `catalog.json`: one entry per collection. It is replaced atomically (write, sync, rename).
- `vectors/<name>.cvec`: the TurboVec index file.
- `docs/<name>.cdocs`: the document log, one record per add or delete.

Each write goes to the log and to the index. The catalog records how many bytes of each file are durable. Open checks
the files against those recorded lengths before it trusts them (see "Persistence and recovery").

## The filter engine

A filter evaluates to two sorted row lists, TRUE and FALSE. The rest are NULL. This is SQL's three-valued logic:

| Filter | TRUE rows | FALSE rows |
|---|---|---|
| `field == v` | postings for `v` | rows with the field present, minus TRUE |
| `field != v` | rows with the field present, minus postings for `v` | postings for `v` |
| `field > v` (and the other orders) | postings in range | rows with the field present, minus TRUE |
| `field IN (...)` | union of postings | present, minus TRUE |
| `NOT f` | FALSE of `f` | TRUE of `f` |
| `f AND g` | intersection | union of FALSE |
| `f OR g` | union | intersection of FALSE |

A row where the field is missing is NULL for every comparison. NULL is never TRUE, and under `NOT` it stays NULL.

The FALSE set costs a pass over every row of the field. It is built only when a parent needs it (`NOT`, or an `AND`/`OR`
under one). A top-level comparison does not build it. That is why a 0.1% filter takes about 0.3 ms.

## Metadata indexes

Implemented in `docstore.rs`. Sizes are for 64-bit targets, from `size_of` on the structs. Memory for the whole store was
measured as one number (BENCHMARKS.md, "Memory"). The split below is computed from the struct sizes, not measured.

| Index | Structure | Lookup | Update | Memory |
|---|---|---|---|---|
| Id to row | `HashMap<u64, u32>` (`by_id`) | O(1) on average | O(1) on add and delete | 16 B per entry, plus hash table overhead |
| Row table | `Vec<Row>`, `Row { id, payload_off, payload_len, live }` | by row number | appended on add; `live` cleared on delete | 24 B per document |
| Value postings, per field | `BTreeMap<Key, Group>`, `Group { code, rows: Vec<u32> }` with rows ascending | equality: O(log V). Range: O(log V + matched values). `IN`: one lookup per value. | add: O(log V) and a push. Delete: nothing; dead rows are skipped when read. | per distinct value: 24 B key, 32 B group, B-tree node share. Per document holding the value: 4 B posting. |
| Presence and codes, per field | `Vec<(u32 row, u32 code)>`, sorted by row; only rows that have the field | candidate checks: binary search per row, or one forward pass | add: O(1) push | 8 B per document that has the field |

Notes:

- `Key` is one of Bool, Int, Float (ordered with `total_cmp`), Text, or Time (microseconds). One field index holds one
  variant. A NULL is not stored, so it has no entry in any index.
- A delete clears the row's `live` flag, removes the id from `by_id`, and leaves the row in the postings and the row table.
  Reads skip dead rows, so a deleted document never matches. Dead rows are reclaimed by compaction (see "Compaction").
- The bitsets built during a query (about rows/8 bytes each) and the bitset in scoped discovery are not stored. They exist
  only for the call.
- There is no in-place metadata update. A document whose metadata changes is deleted and added again.

### Why these structures

- An ordered map per field. Range predicates need ordered keys, and equality uses the same map, so one structure serves
  both.
- Posting lists (value to rows). A filter returns rows, and a row list costs 4 bytes per matching row. NOT and
  three-valued logic need the presence of a field, which the codes list records.
- Sparse codes. A dense code per row and field costs rows times fields. Storing codes only for rows that have the field
  changed a 5,000-field, 20,000-document collection from 877 MB to 54 MB (measured).
- A hash map for ids. Duplicate checks and deletes are by id.

### Alternatives

Measured as whole engines (see "Why a document store" above):

- Stoolap 0.4. Its primary-key index was not used for `IN` lists after a reopen, and `Full` durability made ingest
  600 times slower.
- SQLite with indexed columns. At 1M rows: tenant filter 5.5 ms, compound 24 ms, 0.1% filter 0.34 ms.

Not evaluated, so no claim is made about them: a hash index per field, per-value bitmaps as a stored index, compressed
postings, and sorted arrays in place of the B-tree. A hash index cannot serve range predicates. A plain bitmap per value
costs rows/8 bytes per distinct value. These are arguments, not measurements.

### Not implemented

- A persisted index. Open replays the log to rebuild the indexes (BENCHMARKS.md, known gaps).
- Compressed postings for dense, low-cardinality fields.
- Removing dead postings without a compaction.

## Query path

```text
search(vector, top_k, filter)
  no filter  -> TurboVec top-K over all vectors              (the document store is not read for ranking)
  filter     -> document store: TRUE rows for the filter     (per-field indexes, in memory)
                -> keep ids still present in TurboVec        (stale ids are dropped, not errors)
                -> empty? return []                          (TurboVec not touched)
                -> TurboVec top-K over the allowlist
                -> document store: text and metadata for top-K only (one pread per document)
```

When results include vectors of uncommitted writes, the search asks for up to 64 extra candidates and drops the hits that
are not committed. If fewer than `top_k` committed results come back while more than 64 are pending, it retries once with
the full extra. So it still returns `top_k` committed results when that many exist. Which results rank highest is
approximate: TurboVec scores are quantized, and a larger `k` can change the approximate ordering, so a search under
concurrent writes may rank slightly differently from the same search on a quiet index.

## Write queue and synchronization

Each collection has three locks and one queue:

- `state` (an `RwLock`) guards the document store, the index and the catalog entry. Searches take it for reading. Writers
  take it for writing, and a writer announces itself before it waits, so a continuous reader cannot starve writers.
- `queue` (a `Mutex`) holds the writes waiting for a leader. Writes queue here; a leader drains it.
- `compaction` (a `Mutex`) holds the state of the background compaction (see "Compaction").

A write (add, add_many, delete, delete_many, flush, calibrate, reconcile, compaction swap) is submitted to the queue, and
exactly one caller acts as the leader at a time:

- Adds run as one group, with one index sync and one log sync for the group. A leader lingers up to 2 ms for recent
  writers, so that their writes share its syncs.
- Deletes, flushes, calibrations, reconciliations and compaction swaps run alone, after the adds queued before them.
- Within an add group, the index is synced while the state lock is held, because TurboVec syncs from its in-memory state.
  The log is then synced with the state lock released. The leader takes the lock again to commit. Readers therefore run
  during the log sync.
- A reconciliation never runs inside that window, because it is queued like any other write. This was a bug before V1
  (see CHANGELOG, "Fixed"), and a regression test covers it.

Readers do not take the queue. A group that fails part way through rolls back its members. A failure that cannot be
undone poisons the collection, and every later operation fails until the database is reopened (STORAGE.md).

## Compaction

Deletes leave dead rows in the document store. Compaction reclaims them. It is due when dead rows exceed 4096 and outnumber
live rows (`docstore.rs`, `should_compact`). The check runs after deletes and after adds.

Compaction runs in the background in three steps:

1. A thread builds the new structures from the live documents. The build does not hold the state lock, so searches and
   writes continue.
2. The build is queued as a swap. The swap runs alone, after the adds queued before it, and holds the state lock for
   about 20 to 25 ms at 200,000 live documents (BENCHMARKS.md).
3. The old row table is freed outside the lock.

Deletes and adds made during a build are kept through the swap. A failed compaction does not start another build by itself;
the next delete starts the next attempt. On open, a compaction that did not finish is settled first
(`database.rs`, `settle_compaction`).

Measured in BENCHMARKS.md: searches during a build keep their latency (p95 12.6 ms, against 74 ms for the blocking
compaction it replaced). Peak heap during a build rises, because the old and new row tables both exist until the swap.

## Persistence and recovery

Open works in two phases. First every collection is checked, read-only. Only when every check passes does open settle an
unfinished compaction and repair an incomplete tail. A refused open therefore changes no existing file. It may create the
`LOCK` file and missing `vectors/` and `docs/` directories.

The check compares each file with the lengths the catalog recorded as durable:

- A file that is shorter than its last sync, or whose contents do not match the recorded lengths, is refused with
  `RecoveryError`. The message names the collection, the file and the counts.
- A vector that is not in the committed region of the log, after an interrupted write, is part of an incomplete tail. Open
  removes it and reports the count in `recovery_report()`.
- An uncommitted record at the end of the log (a torn tail, or an add that was not yet committed) is truncated, as after any
  crash. Nothing committed is lost.
- A document that is committed but has no vector, or a delete whose tombstone is missing, is damage to committed data. Open
  refuses it. It never removes committed documents silently.
- Duplicate ids in the log are refused with `RecoveryError`.
- `rebuild(name)` refuses any mismatch. It does not repair.

Explicit repair is a separate call (`repair_collection`, in the Rust core and as `charms.repair_collection` in Python).
Before it removes anything, it writes a quarantine directory: a copy of every document and vector it will remove, with a
manifest, both synced to disk. A repair that is interrupted can be run again. The second run removes only what is still
present, and the quarantine keeps every removed item. Open never repairs committed damage on its own.

Known limits, which are not closed by the current change:

- **Swapped ids are not detected.** The index does not record which document a vector belongs to, and the log holds no
  vectors. If two ids are exchanged inside a valid committed unit, open succeeds and the wrong vector is served. Detecting
  this needs a per-document digest stored in the format. That is a format change, and it is an open owner decision (see
  V1_PROGRESS.md).
- A crash between a delete's index sync and its tombstone now refuses to open until repair. Before the change it finished
  the delete on reopen.
- The quarantine keeps the quantized index, not the original floats. For a collection created with `keep_vectors`, each
  removed document's original vector is also in the quarantine, so the document can be added back exactly. In a `quantized8` collection the quarantine holds the 8-bit value that was stored, so the document comes back at that precision. For other
  collections, a repaired vector can only be restored by adding it again from source data.

The rules for what each crash state leaves behind are in STORAGE.md, "What a failure leaves behind" and "Reconciliation
on open".

## Rust and Python boundary

- The Python methods that call the core go through `guarded()`. That releases the GIL for the call, and it catches a
  panic so it cannot cross into Python; the panic becomes `VectorStoreError`.
- Python objects hold the core handle through an `Arc`. After `VectorDB.close()` its handle is gone, and later calls on it
  raise an error. A closed collection raises `CollectionClosedError`.
- Errors are a single Rust enum (`CharmsError`). Each variant maps to one Python exception class under `CharmsError`.
- Vectors may be given as lists, tuples or array-likes such as numpy arrays (spec section 83).

## Concurrency model

- One process per database directory. Threads in that process may use the same `VectorDB` and `Collection` objects.
- Many searches run concurrently with each other and with the log sync of a write.
- Writes to one collection are serialized through its queue. Writes to different collections are independent, except for
  catalog changes (create and drop), which are shared.
- Flush, compaction swaps and reconciliation are queued writes. The background compaction build holds no lock during the
  build itself.
- Power loss is not tested on hardware. Process crashes (`kill -9`) and torn records are tested.

## Deviations from the design specification

Each deviation was chosen to satisfy another requirement in the spec, or because the spec's design did not hold up in
measurement. They are listed here so they are not rediscovered later.

| Spec | Implemented | Reason |
|---|---|---|
| Section 4.2: one `documents` table in Stoolap | One document store per collection (`docs/<name>.cdocs`), with indexes in memory | Filtered search and ingest were limited by the metadata engine (BENCHMARKS.md). |
| Section 9/10: filter compiled to SQL | Filter AST evaluated by the document store | No SQL is built from user input at all. |
| Section 13: index on frequently filtered fields | An index per metadata field, held in memory | Same result as a database index, with no per-row table reads. |
| Section 25/65: a separate lock | `LOCK` file, held for the life of the handle | Same as spec. |
| Section 69: dimension must be a multiple of 8 | Any positive dimension whose padded size fits TurboVec, zero-padded internally | The spec's `dimension=3` example must work. Zero padding leaves dot products and norms unchanged. |
| Section 73: names `[a-zA-Z0-9_-]` | `[a-z0-9_]`, starting with a letter, max 64 | Names become file names. Rejected, not sanitized. |
| Section 67/86: sync on every write | Sync every 1000 adds, every delete, and on `flush()`. `durable=True` syncs every add. | Per-add sync made ingest quadratic. See STORAGE.md. |
| Section 74: `rebuild(name)` | Re-runs reconciliation on the collection and rewrites the index file if it changed | A true rebuild needs the source vectors, which Charms does not keep. |
| Section 18: `search` results | Same shape, plus `metadata` as a dict | |
| Section 47/74 error model | Every variant mapped to a Python class under `CharmsError` | |
| Section 16/72: MSRV 1.89 | MSRV 1.89 for charms-core | The Python crate is built on stable only. The full build is verified by CI, not on the reference machine. |

## Metadata schema rules

- A field name joins the schema the first time a record uses it, with the type of that first value. A later record may
  use any subset of the fields. Missing fields are NULL.
- A value whose type does not match the field's type raises `InvalidMetadataError`. Integers widen to floats up to 2^53 in magnitude; larger integers are refused, since a float would round them. Mixed numeric
  comparisons in filters are allowed, and evaluated by value.
- Field and collection names: lowercase letters, digits and `_`, starting with a letter, at most 64 characters.
- A field keeps its type for the life of the collection.

## Not implemented

- Persisted metadata index (open replays the log).
- In-place metadata update.
- Multi-process access to one database.
- Real power-loss testing.
