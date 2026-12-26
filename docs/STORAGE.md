# Storage and durability

## Layout

```text
<root>/LOCK                  advisory lock, held while the database is open
<root>/catalog.json          format version, collections: dimension, bit width, metadata schema
<root>/docs/<name>.cdocs     document store: text and metadata, append-only
<root>/vectors/<name>.cvec   vector index (TurboVec) for each collection
```

The document log is the source of truth for documents. TurboVec holds the vectors. The log holds no vectors unless the collection keeps them (see the PUT record below), so
**a lost index file cannot be rebuilt by Charms**. Its vectors must be re-added from your source data.

Indexes (per metadata field) live in memory. They are rebuilt from the log on open.

### Older file names

Databases written by earlier builds use `.zdocs` and `.zvec` for the same two files. Opening such a database renames
each file to its current name, inside its own folder, and syncs the folder. A collection that has both names is refused
before any rename happens. The fixture in `tests/fixtures/db_fixture` is an old-name database, so the compatibility test
checks this path.

## Locking

1. **`LOCK`** (exclusive `flock`) is held for the lifetime of a `VectorDB` handle. A second open, in this process
   or another, raises `DatabaseLockedError`.
2. The catalog and logs are only written by the process that holds `LOCK`.

## The document log

Each record is a frame: `length (u32 LE)`, `crc32 (u32 LE)`, then the payload. The CRC is IEEE CRC-32, the zlib one.

- **PUT**: id, text, and the metadata fields the document carries. Missing fields are not stored (they are NULL). In a collection created with `keep_vectors`, the record ends with the original vector. For `float32` storage it is a u32 count, then that many float32 values. For `quantized8` storage the count word has its top bit set, and it is followed by the minimum and the step as float32, then one byte per dimension. Records without a vector end after the metadata. All three forms read correctly, and a collection's storage is fixed in its catalog entry.
- **DEL**: a tombstone for an id. A later PUT of the same id is a new document.

On open, the log is replayed from the start:

| What is found at the end of the log or in the middle | Result |
|---|---|
| A frame cut off by the end of the file (header or payload) | Torn tail. Truncated to the last valid frame. Earlier records are kept. |
| Zeros from the last valid frame to the end | Torn tail. Truncated. (A file system may extend a file before writing data.) |
| A bad CRC or undecodable frame followed by more data | `RecoveryError`. The database does not open. Later records are never dropped silently. |

Compaction runs when dead records outnumber live ones and there are more than 4096 dead. It runs in the background:
a thread reads the log up to a snapshot, writes the live records to a temporary file, syncs it, and replays that file into
a new row table. It then copies the frames written since the snapshot. Only the swap holds the collection lock: it copies
the last tail, syncs, records the pending lengths in the catalog, releases the log's file handle (Windows refuses to
rename over an open file), renames the temporary file over the log, syncs the directory, and swaps in the new row table.
The old row table is freed after the lock is released. Each build writes its own temporary log, named
`<name>.log.compact.<pid>-<seq>`, so no two builds share a name. A failed or panicking build removes its temporary log. A
panic clears the collection's running flag, so the next delete starts the next compaction. Opening removes every
temporary log of a collection. Closing the database (dropping it, or dropping the collection) stops its build thread and
waits for it to end. If the OS refuses the thread, nothing runs, the running flag is cleared, and the next delete tries
again. If the flag is set with no thread to wait for, the drop gives up that wait after five seconds rather than hang. A build that has not swapped yet fails at its next check of the collection state, so the wait is
bounded by one snapshot write and replay: about 8 ms for the 10,000-document fixture in the test suite, with a delete that
started a build just before the drop. A failure before the
rename undoes itself, and the collection stays usable. A failure after the rename poisons the collection, and a reopen
settles it by the rules in `docs/R3.md`, section 5. Deletes made during a build remain as dead rows until the next
compaction (`docs/R3.md`, section 14). When a swap succeeds and the threshold is still crossed (the deletes made during
the build were enough), the next compaction starts at once. A failed compaction is not retried by itself: the next
delete starts the next attempt. Dead records below the threshold are kept until the threshold is crossed, which is the
policy, not a defect. On Windows the directory sync that makes the rename durable is not performed (`sync_parent`
does nothing outside Unix), and the swap there is untested (`docs/R3.md`, section 15).

`drop_collection` deletes the collection's files. On Windows that fails while a Python object still holds the collection
open. Drop the handle first, then drop the collection.

## Ingest order

Writes to a collection are queued. One leader at a time runs a group of them, so a group's syncs and rollback never
overlap another group's. Readers do not take the queue. The steps below describe one write. A group shares the index sync
and the log sync among its writes, and a failure rolls back the whole group (docs/CONCURRENCY.md, "Group commit").

### `add`

1. Validate the record. A field name the schema lacks extends the schema, with the type of its first value. The catalog
   is written first, so a record that uses a new field never reaches the log before the catalog knows the field.
2. Write the PUT frame to the log (not yet visible to readers).
3. Add the vector to the in-memory index.
4. At a sync boundary (every 1000 adds, or every add with `durable=True`), sync the index file under the lock. Then
   release the lock, sync the log, take the lock again, and make the document visible. If either sync fails, the vector
   is removed, the index is synced again, and the log is truncated back. If the re-sync or the truncation fails, the
   collection is poisoned.
   Between the index sync and the commit, the vector is in the index and its document is not committed. Searches
   exclude such documents, and ask for up to 64 extra results to make up for them, retrying with all of the pending count
   only when that is not enough (see the search rule in ARCHITECTURE.md).

### `add_many`

A batch is all-or-nothing:

1. Validate every record: ids, vectors, metadata, duplicates within the batch and against stored documents.
   If the batch introduces fields, the new schema is written to the catalog. No document is written yet.
2. Write every PUT frame to the log, in one write.
3. Add every vector to the index.
4. Sync the index file, then the log.
5. Make the documents visible.

Step 4 syncs the index under the lock, then the log with the lock released, then commits under the lock. If step 2, 3 or
4 fails, the vectors added so far are removed, the index is synced again, and the log is truncated to its
length before the batch. If the truncation fails, the collection is poisoned: the batch's bytes would
otherwise stay in the log in front of later writes.

## Deletes

`delete_many` does the same steps for a batch, with one index sync and one log sync. Every id must exist and be unique,
or nothing changes. The log sync runs with the collection lock released, as for adds.

`delete` (one id):

1. Remove the vector from the in-memory index, and sync the index file. A deleted vector is gone from disk before the
   tombstone is written.
2. Write a DEL frame to the log.
3. Sync the log.
4. Make the deletion visible.

If step 1's sync, step 2 or step 3 fails, the collection is **poisoned**. Its in-memory state is ahead of its durable state,
and it cannot be fixed safely in place. Every later operation on that collection returns `PersistenceError` until the
database is reopened. Reopening replays the durable state.

## Reconciliation on open

The index file and the log can disagree after a crash. Opening checks every collection before it changes any file. The
check uses two boundaries that the catalog records at each flush, close and delete: the **committed log length**
(`durable_log_len`) and the **recorded vector count** (`durable_vectors`).

- Bytes past the committed log length are the tail of an interrupted write. A document in that tail with no vector was
  an add whose vector never reached the disk. It is removed, and counted as `orphaned_rows_removed`.
- A vector past the recorded count is the tail of an interrupted add: the index was synced and the log was not. It is
  removed, and counted as `orphaned_vectors_removed`. The index can hold at most `index count - recorded count` such
  vectors. More orphan vectors than that are not a tail, and they refuse the open.

Anything else refuses the open with `RecoveryError`, and changes nothing:

| Found | Why it is damage | Refused as |
|---|---|---|
| A live document inside the committed log, with no vector | The index is synced before the log, so a committed document always has its vector. | Names the collection, both files, the count and up to five ids. |
| A vector whose last log frame is a delete inside the committed log | A delete removes the vector before it writes the tombstone, so the vector should not exist. | The same, for the deleted ids. |
| More orphan vectors than the recorded count allows | They cannot all be an interrupted add. | The same. |

A committed document without its vector also covers a delete that stopped after its index sync and before its tombstone
reached the disk. Such a delete used to finish silently on reopen. It now refuses, because the policy forbids removing a
committed document without an explicit repair.

Other checks, which also refuse before any change:

- a log shorter than its recorded length, checked before the log is read, so a torn tail is not cut back first;
- a log whose synced part is damaged at its end (the bytes are kept, the open is refused);
- a missing log, which is refused and not recreated empty, while the catalog says it held synced bytes;
- a vector index shorter than its recorded count, or missing, or unreadable;
- two live records with the same id, in the log (`RecoveryError`).

A clean close records the lengths it synced, so that the next open counts those documents as committed. Before this, a
clean close recorded nothing, and documents it had synced were tail until the next flush.

### Repair

`repair_collection(path, name)` is the explicit, destructive repair. It is not run by `VectorDB::open`. It takes the
database lock, so the database must be closed, and then:

1. Checks the collection the same way the open does, and finds every document and vector that the open refuses. This
   step only reads, and so does the settling of an interrupted compaction as it is planned.
2. Writes a **quarantine** under `<root>/quarantine/<name>-NNNN/`. It is the first write of the repair, and it comes
   before anything is removed or changed. It holds a copy of the index file as it was (byte for byte; Charms keeps the
   quantized index, not the original vectors, so this copy is the only record of the removed vectors), the torn tail of
   the log (the bytes past its last valid frame, which step 3 truncates), and `manifest.json` with each removed
   document's id, text and metadata (and its original vector, when the collection keeps vectors), and the removed vector ids. Each file is synced and renamed into place, the
   `quarantine/` directory entry is synced when it is created, and the manifest is written last, so a quarantine without a
   manifest is incomplete. `read_quarantine(dir)` reads one back.
3. Settles an interrupted compaction, removes the stale catalog temporary, and truncates the torn tail. Only now does
   anything the quarantine holds leave the disk.
4. Tombstones the removed documents, and syncs the log.
5. Lowers the recorded vector count by the number of vectors to remove, removes them from the index, and syncs the index.
6. Records the new lengths.

A repair that stops at any step leaves a database that opening either accepts or refuses, and running the repair again
finishes the job. Each run writes its own quarantine, and never overwrites an earlier one. Between them the quarantines
hold every item the repairs removed. A repair with nothing to remove writes nothing and returns no quarantine.

`rebuild(name)` checks an open collection the same way, but with no interrupted tail: every mismatch is refused, and
nothing is removed. It is a queued write: it runs after the adds queued before it, and after an add group that is still
syncing its log, so it never treats that group's vectors as strays.

Both kinds of repair are durable. `db.recovery_report()` returns the counts from the open. A non-zero count after a
crash is expected when adds were not flushed. It means the unsynced window was discarded, not that data was corrupted.

Limits of what can be detected:

- **Swapped ids are not detected.** The index does not record which document each vector belongs to, and the log holds
  no vectors. An index whose ids were swapped with each other opens, and serves each document's text with the other
  document's vector. A swap inside the log, with a valid checksum, is the same. Tests record this
  (`swapped_ids_in_an_older_unit_are_not_detected`, `swapped_ids_in_the_newest_unit_are_not_detected`).
- **A vector has no position in the committed log.** A vector with no document is judged only by the count. A stray
  vector with no document can therefore pass as a tail, when the index holds fewer vectors than the allowance.
- **Adds since the last flush, close or delete are not committed** until one of them records the lengths. A
  sync-boundary add (every 1000 adds) that the log holds is tail to the check. Corruption in it is removed, not refused.
- **A database created before the lengths were recorded** has no committed boundary (`durable_log_len` reads as 0), so
  every mismatch is treated as tail, as in earlier releases.

A compaction that was interrupted is settled on open by the catalog's pending record (docs/R3.md, section 5): the log is
either the compacted length or the length before the compaction, and anything else refuses to open. A file damaged in its
middle fails the same way, with its own named error. Databases created before this rule have no
recorded lengths, so the check does not apply to them.

A delete lowers the recorded lengths before it changes anything on disk. The index loses one vector per deleted document
when it is synced, and the log shrinks only when compaction runs. So the vector count is lowered by the number of
documents deleted, and the log length is zeroed only when compaction is due. A crash in the middle of a delete can then
leave each file no shorter than its recorded length less that amount, and the check stays on. The lengths are recorded
again once the delete is synced.

## Consistency across the two files

A write changes two files: the vector index and the document log. Charms does not make them one atomic transaction. No
journal covers both files, and the operating system does not offer a transaction across two files. Each operation
instead follows a fixed order of durable steps, and the rules on open decide what a crash can leave behind.

### Order of durable steps

| Operation | Steps, in order |
|---|---|
| `add`, `add_many` | Write the log bytes. Add the vectors in memory. At a sync boundary: sync the index file, then the log. Make the documents visible. |
| `delete`, `delete_many` | Lower the recorded lengths. Remove the vectors in memory. Sync the index file. Write the tombstones. Sync the log. Compact if due. Record the lengths. |
| `flush()` | Sync the index file, then the log, for each collection. Record the lengths. |

Adds sync the index first. So once a log sync has returned, every document it covers has its vector on disk too.
Deletes sync the index before they write tombstones. So once the index sync returns, the vector is gone for good. The
document is then removed on the next open, whether or not its tombstone reached the disk.

### What a failure leaves behind

The error column is what the call returns. The last column is what the next open produces, at the level of one
document. "Poisoned" is defined in the section above.

| Failure | Error returned | Collection afterwards | After reopen |
|---|---|---|---|
| `add` or `add_many` is rejected by the index before the log is synced (for example, `store.add` fails) | Yes | Undone in memory and in the log. Usable. | Absent. |
| `add` or `add_many`: writing the log bytes fails | Yes | Poisoned. The write is not trusted to have been truncated. | The leftover bytes are unsynced documents. Those without a vector are removed. |
| `add` or `add_many`: index sync succeeds, log sync fails | Yes | Undone, and usable, if the index re-sync and the truncation succeed. Poisoned if either fails. | Can be present. The vector is on disk, so reconciliation keeps the document if its bytes survived. An error can still have been applied. |
| `add` or `add_many`: truncating the log back fails | Yes | Poisoned. | Leftover bytes are unsynced documents. Those without a vector are removed. |
| `delete` fails at the index sync | Yes | Poisoned. | Present, with its vector. The delete was not applied. |
| `delete` fails after the index sync (tombstone or log sync) | Yes | Poisoned. | Absent if the tombstone bytes reached the disk. Otherwise the document is committed with no vector, so open refuses with `RecoveryError` until `repair_collection` removes it, into the quarantine. |
| Compaction fails after the rename | Yes | Poisoned. | The log on disk is replayed. Its live documents are the same either way. |
| `flush()` fails | Yes | Usable. Nothing already synced is undone. | Whatever reached the disk. |
| A panic in the group's leader, after the index sync | Yes, for every write in the group (the panicking thread unwinds) | Poisoned. | The index was synced and the log bytes were written, so the group's writes may be present. Reconciliation keeps them if both files hold them. |
| Power loss during `add_many` | No error (the process did not return) | Not applicable | A prefix of the batch can survive. The index is synced first, and the log bytes may be partly on disk. A process crash gives all or nothing. |

With group commit, one failure affects a whole group. An `add` or `add_many` that is in a group whose log sync fails gets
the error and is rolled back with the group, and nothing in the group is visible. A write that the group rejects on its
own (a duplicate id, a bad vector) gets its own error and does not affect the others. A write returns only after its
sync, or after its rollback.

After an error, check with `get()` or `count()` before retrying. An error means the write may or may not have been
applied. Retrying an add that was applied returns `DuplicateId`.

### What reopen guarantees

- Synced data is never dropped silently. A file shorter than its last sync, a missing file, or a synced record damaged
  at its end fails the open with `RecoveryError`, and the file is left as it was (tested).
- A document or vector from an interrupted write, past the committed lengths, is removed. The counts are in
  `db.recovery_report()`. A count above zero after a crash is expected for adds that were not synced.
- Any other mismatch between the two files refuses the open, and changes nothing. Only `repair_collection` removes it,
  and it writes a quarantine first.
- A poisoned collection refuses every operation until the database is reopened.
- A reopen is only accepted when the index and the log agree after reconciliation.

### What users can expect

- After `flush()` returns, or after an add with `durable=True` or an `add_many` returns, the data survives a process
  crash and a power loss, as far as the platform's `fsync` holds. Power loss has not been tested on hardware.
- After `delete` returns `Ok`, the deletion survives, with the same caveat.
- `add_many` is all or nothing across a process crash and across errors Charms reports. A power loss during it can leave
  a prefix of the batch.
- Each collection is separate. `db.flush()` syncs the collections one after another. There is no transaction across
  collections, and none across several calls.

### Limits

- Adds that were not synced are lost on a crash, by design. The default `Normal` syncs every 1000 adds.
- A swapped id inside a valid, committed unit is not detected on open. Detecting it needs a per-document digest, which is a format change. V1 accepts this limit (review M2).
- A vector index that is lost cannot be rebuilt from the log, because the log holds no vectors. Opening refuses, and the
  vectors have to be added again from the source data.
- Each collection's index and log are checked against each other only on open. A file changed by another process while
  Charms is open is not detected until the next open.

## Durability policy

| Operation | Durability |
|---|---|
| `add` | Synced every `SYNC_INTERVAL` (1000) adds, and each sync records its lengths as durable. Adds after the last sync are unsynced: lost on crash, and reconciliation removes what is left of them. Such adds have no durable record yet, so a corrupt length among them is read as a torn tail. Call `flush()` to close that window. |
| `add` with `durable=True` | Every add is synced before it returns. |
| `add_many` | Synced before it returns, and its lengths are recorded as durable before it returns. Recovery treats a synced group as committed, so a corrupt frame inside it refuses the open. |
| `delete` | The index sync and the log sync happen before it returns. |
| `flush()` | Syncs the index file and the log of every collection. Every add made before `flush()` returns survives a process crash **and** a power loss. |
| Clean close | Dropping the database flushes every collection, closes it, and waits for its compaction thread. Unsynced adds are synced, and their lengths recorded. A collection handle that outlives the database writes nothing when it is dropped: it was closed, and its files may belong to a newer open. |

`durable=True` makes every add power-safe on return. The default, `Normal`, gives the same guarantee after `flush()`.

## Crash tests

- `test_kill_minus_9_mid_write_leaves_consistent_database` (Python): SIGKILL during a write stream. Every live document
  must be searchable after reopen.
- `test_flush_makes_adds_survive_kill_minus_9` (Python): adds covered by a `flush()` survive SIGKILL.
- `torn_tail_is_truncated_and_earlier_records_survive`, `zero_filled_tail_is_treated_as_torn`,
  `corruption_in_the_middle_is_an_error_not_a_silent_drop` (Rust, log level).
- `document_without_vector_is_removed_on_reopen`, `vector_without_document_is_removed_on_reopen` (Rust, collection level):
  the tail of an interrupted write, past the catalog's lengths. The catalog is rewound to the flush, as a crash leaves it.
- `recovery.rs` (Rust, the policy): `a_committed_document_without_its_vector_fails_closed`,
  `a_vector_of_a_committed_delete_fails_closed`, `a_delete_interrupted_before_its_tombstone_fails_closed`,
  `a_corrupt_committed_record_fails_closed`, `a_damaged_index_fails_closed`, `duplicate_ids_in_the_log_are_refused`,
  `a_shortened_index_fails_closed_by_the_count_check`: each refusal leaves every file as it was, byte for byte, and
  repeats the same error on a second and third open.
  `an_orphan_vector_past_the_recorded_count_is_an_interrupted_write`, `an_uncommitted_tail_with_vectors_recovers`,
  `an_uncommitted_document_without_its_vector_is_removed`, `a_torn_tail_is_truncated_and_nothing_committed_is_lost`:
  legitimate tails recover as before.
  `repair_quarantines_then_removes_exactly_what_it_lists`, `repair_stopped_after_the_quarantine_repeats_cleanly`,
  `repair_stopped_part_way_through_the_removal_repeats_cleanly`, `repair_stopped_after_the_index_leaves_a_clean_database`:
  the repair and its interruptions.
- `poisoned_collection_refuses_every_operation` (Rust).
- `failed_delete_poisons_and_reopen_keeps_the_document`, `failed_add_with_failing_index_poisons_and_reopen_leaves_no_trace`,
  `failed_add_many_with_failing_index_poisons_and_reopen_is_all_or_nothing` (Rust): real index-write failures, injected by making the index file
  refuse writes (Unix only; the tests refuse to run as root).
- `failed_undo_poisons_and_reopen_removes_the_orphan_frames` (Rust): a failing truncation poisons the collection, and the
  orphan frames do not produce a duplicate id on the next open.
- `missing_vector_index_is_refused_without_changes`, `missing_document_log_is_refused_and_not_recreated`,
  `log_cut_short_after_sync_is_refused_without_changing_the_file`, `damaged_synced_record_is_refused_without_truncation`
  (Rust): refusals on open.
- `crash_during_delete_does_not_hide_a_missing_index` (Rust): a crash inside a delete's window still refuses a missing index.
- `search_in_window_returns_full_top_k_from_committed_documents`, `filtered_search_in_window_never_returns_uncommitted_documents`,
  `search_in_delete_window_skips_the_removed_vector_and_stays_full` (Rust): searches while a write is between its index sync
  and its commit. A barrier holds the write there.
- `failed_log_sync_in_window_rolls_back_and_stays_usable`, `failed_log_sync_in_delete_window_poisons_and_reopen_completes_the_delete`,
  `pending_documents_are_invisible_to_get_count_and_search`, `acknowledgement_comes_after_the_log_sync`,
  `crash_after_group_index_sync_keeps_the_whole_group` (a copy of the directory taken inside the window is reopened),
  `torn_group_log_keeps_a_prefix_and_removes_stray_vectors` (a copy cut inside the batch's frames),
  `acknowledged_writes_are_seen_and_acknowledged_deletes_are_not` (Rust): concurrent writers, deleters and searchers.
  (Rust): a log sync that fails with the lock released.
- `concurrent_inserts_and_searches_return_committed_full_results` (Rust): writers and readers on one collection. Every
  result is committed, has no repeat, and the result is full.
- `group_that_fails_its_log_sync_rolls_back_every_member`, `grouped_writes_fail_individually_and_the_rest_commit` (Rust):
  writes queued behind a leader run as one group. A failing log sync rolls back every member. A rejected member fails
  alone.
- `tests/test_concurrency.py` (Python): several threads write through the API, then the database is reopened.

Power loss is not tested here. The `fsync` guarantees come from the platform, and they have not been checked on real
hardware.

## Index file format

TurboVec `IdMapIndex` v7 snapshot, written with `sync()` (temp file, sync, atomic rename). The file stores the padded
dimension. Charms keeps the logical dimension in the catalog.
