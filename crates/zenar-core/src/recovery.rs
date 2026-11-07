//! Checks on open, the explicit repair, and the quarantine that a repair writes first.
//!
//! The document log and the vector index are two files. The catalog records how much of the log, and how many
//! vectors, were synced at the last flush, delete or close: `durable_log_len` and `durable_vectors`. Bytes past
//! the log length, and vectors past the recorded count, are the tail of an interrupted write. Anything else that
//! disagrees between the two files is damage. Opening refuses damage and changes nothing. `repair_collection`
//! removes it, after it has written a quarantine that holds everything it removes.
//!
//! What the format can tell apart is limited. A vector carries no position in the committed log, so a vector with
//! no document is treated as tail when the index holds more vectors than the catalog records. Swapped ids are not
//! detectable at all. See docs/STORAGE.md, "Reconciliation on open".

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::catalog::Catalog;
use crate::docstore::{DocStore, DocumentRow, io_err, sync_parent};
use crate::error::ZenarError;
use crate::storage::VectorStore;
use crate::value::MetaValue;

/// How many ids an error message names before it says how many more there are.
const SAMPLE: usize = 5;
/// The copy of the vector index inside a quarantine.
const SNAPSHOT: &str = "index.zvec";
/// The quarantine's manifest. Its presence, renamed into place last, is what makes a quarantine complete.
const MANIFEST: &str = "manifest.json";
const MANIFEST_VERSION: u32 = 1;

/// How the document log and the vector index disagree, judged against the committed log length and the recorded
/// vector count.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Mismatch {
    /// Live documents whose frame ends inside the committed log, with no vector. Damage.
    pub missing_committed: Vec<u64>,
    /// Vectors whose document was deleted by a DEL frame inside the committed log. Damage.
    pub deleted_committed: Vec<u64>,
    /// Live documents with no vector whose frame ends past the committed log. An interrupted add.
    pub tail_documents: Vec<u64>,
    /// Vectors with no live document, other than `deleted_committed`. Tail if within `allowance`.
    pub orphan_vectors: Vec<u64>,
    /// The vectors the index holds past the recorded count. Orphans beyond this cannot be tail.
    pub allowance: usize,
}

impl Mismatch {
    /// The refusal for this collection, or `None` when every mismatch is an interrupted tail within its allowance.
    /// The message names the collection, both files, the counts and a sample of ids. It never says the
    /// database was changed, because nothing was.
    pub fn refusal(
        &self,
        name: &str,
        log: &Path,
        index: &Path,
        committed_len: u64,
    ) -> Option<String> {
        let mut findings = Vec::new();
        if !self.missing_committed.is_empty() {
            findings.push(format!(
                "{} live document(s) inside the committed part of {} (the first {committed_len} bytes) \
                 have no vector in {}: ids {}",
                self.missing_committed.len(),
                log.display(),
                index.display(),
                sample(&self.missing_committed)
            ));
        }
        if !self.deleted_committed.is_empty() {
            findings.push(format!(
                "{} vector(s) in {} belong to documents deleted inside the committed part of {}: ids {}",
                self.deleted_committed.len(),
                index.display(),
                log.display(),
                sample(&self.deleted_committed)
            ));
        }
        if self.orphan_vectors.len() > self.allowance {
            findings.push(format!(
                "{} vector(s) in {} have no document, and only {} vector(s) past the recorded count can be \
                 an interrupted write: ids {}",
                self.orphan_vectors.len(),
                index.display(),
                self.allowance,
                sample(&self.orphan_vectors)
            ));
        }
        if findings.is_empty() {
            return None;
        }
        Some(format!(
            "collection {name:?}: {}. Nothing was changed. Restore the files from a backup, or run \
             repair_collection to quarantine and remove them",
            findings.join("; ")
        ))
    }
}

fn sample(ids: &[u64]) -> String {
    let shown: Vec<String> = ids.iter().take(SAMPLE).map(u64::to_string).collect();
    if ids.len() > SAMPLE {
        format!("{} and {} more", shown.join(", "), ids.len() - SAMPLE)
    } else {
        shown.join(", ")
    }
}

/// Compares a replayed log with the ids in the index. `committed_len` is the length the catalog recorded as
/// synced, and `recorded_vectors` the count it recorded. Read only.
pub(crate) fn classify(
    docs: &DocStore,
    vector_ids: &HashSet<u64>,
    index_len: usize,
    recorded_vectors: usize,
    committed_len: u64,
) -> Mismatch {
    let mut out = Mismatch {
        allowance: index_len.saturating_sub(recorded_vectors),
        ..Mismatch::default()
    };
    let mut live = HashSet::new();
    for (id, frame_end) in docs.live_frame_ends() {
        live.insert(id);
        if !vector_ids.contains(&id) {
            if frame_end <= committed_len {
                out.missing_committed.push(id);
            } else {
                out.tail_documents.push(id);
            }
        }
    }
    let mut orphans: Vec<u64> = vector_ids
        .iter()
        .copied()
        .filter(|id| !live.contains(id))
        .collect();
    orphans.sort_unstable();
    for id in orphans {
        match docs.del_end(id) {
            Some(end) if end <= committed_len => out.deleted_committed.push(id),
            _ => out.orphan_vectors.push(id),
        }
    }
    out.missing_committed.sort_unstable();
    out.tail_documents.sort_unstable();
    out
}

/// What a repair removed, and where the quarantine that holds it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepairReport {
    pub collection: String,
    /// Documents tombstoned by the repair, sorted.
    pub documents_removed: Vec<u64>,
    /// Vectors removed from the index by the repair, sorted.
    pub vectors_removed: Vec<u64>,
    /// The quarantine directory, or `None` when there was nothing to repair and nothing was written.
    pub quarantine: Option<PathBuf>,
}

/// One document held by a quarantine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuarantinedDocument {
    pub id: u64,
    pub text: String,
    /// Field name to value. Timestamps are written as RFC 3339 strings.
    pub metadata: Map<String, Value>,
}

/// A quarantine read back from disk.
#[derive(Debug, Clone, PartialEq)]
pub struct Quarantine {
    pub collection: String,
    pub documents: Vec<QuarantinedDocument>,
    /// The ids of the vectors the repair removed. Their values are in `index_snapshot`: Zenar keeps the
    /// quantized index, not the vectors it was given, so the snapshot is the only copy of them.
    pub vectors: Vec<u64>,
    /// The index file as it was before the repair, byte for byte.
    pub index_snapshot: Option<PathBuf>,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    version: u32,
    collection: String,
    /// The committed log length the repair ran against.
    log_bytes: u64,
    documents: Vec<QuarantinedDocument>,
    vectors: Vec<u64>,
    index_snapshot: Option<String>,
}

/// Removes what opening refuses. Writes a quarantine first, then removes exactly the documents and vectors that
/// the quarantine lists. Not run by `VectorDB::open`. Safe to run again after an interruption: each run checks
/// the files again, and writes a new quarantine for whatever is still wrong.
///
/// The database must not be open in another handle. Returns an empty report, and writes nothing, when the
/// collection has no mismatch.
pub fn repair_collection(path: impl AsRef<Path>, name: &str) -> Result<RepairReport, ZenarError> {
    let root = crate::database::absolute(path.as_ref())?;
    let _lock = crate::database::acquire_lock(&root)?;
    let catalog = Catalog::open(&root.join("catalog.json"))?;
    catalog.clear_stale_temp();
    let entry = catalog
        .get(name)?
        .ok_or_else(|| ZenarError::CollectionNotFound(name.to_string()))?;
    let settled = crate::database::settle_plan(&root, name, &entry)?;
    crate::database::settle_apply(&root, &catalog, name, settled)?;
    let committed_len = settled.unwrap_or(entry.durable_log_len);

    let log = crate::database::docs_path(&root, name);
    let index = crate::database::index_path(&root, name);
    if !log.exists() {
        return Err(ZenarError::RecoveryError(format!(
            "collection {name:?}: the document log {} is missing. Repair does not recreate it",
            log.display()
        )));
    }
    let mut docs = DocStore::open_unchecked(&log, entry.schema()?, committed_len)?;
    docs.truncate_torn_tail()?;
    let mut store = if index.exists() {
        VectorStore::load(&index, entry.dimension)?
    } else {
        match entry.dimension {
            Some(dim) => VectorStore::new(dim, entry.bit_width)?,
            None => VectorStore::new_lazy(entry.bit_width)?,
        }
    };
    let ids: HashSet<u64> = store.ids().collect();
    let mismatch = classify(
        &docs,
        &ids,
        store.len(),
        entry.durable_vectors,
        committed_len,
    );

    let mut documents: Vec<u64> = mismatch
        .missing_committed
        .iter()
        .chain(&mismatch.tail_documents)
        .copied()
        .collect();
    documents.sort_unstable();
    let mut vectors: Vec<u64> = mismatch
        .deleted_committed
        .iter()
        .chain(&mismatch.orphan_vectors)
        .copied()
        .collect();
    vectors.sort_unstable();
    let mut report = RepairReport {
        collection: name.to_string(),
        documents_removed: Vec::new(),
        vectors_removed: Vec::new(),
        quarantine: None,
    };
    if documents.is_empty() && vectors.is_empty() {
        return Ok(report);
    }

    // The quarantine comes first. Nothing below runs unless it is complete.
    let rows = docs.fetch(&documents)?;
    let dir = write_quarantine(&root, name, &index, &rows, &vectors, docs.log_len())?;
    stop_at(RepairStop::QuarantineWritten)?;

    // Documents first, as a delete does: the tombstones are synced before the vectors go, so a crash in between
    // leaves the vectors that the open refuses. Then the recorded count is lowered before the index shrinks, so
    // the shortened-file check does not fire on the interrupted state.
    for (i, id) in documents.iter().enumerate() {
        let staged = docs.stage_delete(*id)?;
        docs.commit(staged);
        stop_at(RepairStop::DocumentTombstoned(i + 1))?;
    }
    docs.sync()?;
    let removing = vectors.len();
    catalog.update(name, |e| {
        e.durable_vectors = e.durable_vectors.saturating_sub(removing);
    })?;
    for id in &vectors {
        store.remove(*id);
    }
    store.sync(&index)?;
    stop_at(RepairStop::IndexSynced)?;

    let log_len = docs.log_len();
    let count = store.len();
    catalog.update(name, |e| {
        e.durable_log_len = log_len;
        e.durable_vectors = count;
        e.compaction_pending = None;
    })?;
    report.documents_removed = documents;
    report.vectors_removed = vectors;
    report.quarantine = Some(dir);
    Ok(report)
}

/// Reads a quarantine directory written by `repair_collection`. Fails if its manifest is missing, which means
/// the quarantine was interrupted before it was complete.
pub fn read_quarantine(dir: impl AsRef<Path>) -> Result<Quarantine, ZenarError> {
    let dir = dir.as_ref();
    let bytes = fs::read(dir.join(MANIFEST)).map_err(io_err)?;
    let manifest: Manifest = serde_json::from_slice(&bytes).map_err(|e| {
        ZenarError::RecoveryError(format!(
            "quarantine {}: unreadable manifest: {e}",
            dir.display()
        ))
    })?;
    if manifest.version != MANIFEST_VERSION {
        return Err(ZenarError::RecoveryError(format!(
            "quarantine {}: manifest version {} is not {MANIFEST_VERSION}",
            dir.display(),
            manifest.version
        )));
    }
    let index_snapshot = match manifest.index_snapshot {
        Some(file) => {
            let path = dir.join(&file);
            if !path.exists() {
                return Err(ZenarError::RecoveryError(format!(
                    "quarantine {}: the index snapshot {file} is missing",
                    dir.display()
                )));
            }
            Some(path)
        }
        None => None,
    };
    Ok(Quarantine {
        collection: manifest.collection,
        documents: manifest.documents,
        vectors: manifest.vectors,
        index_snapshot,
    })
}

/// Writes a new quarantine directory: the index file byte for byte, then the manifest. Each file is written to a
/// temporary name, synced, and renamed into place, and the directory is synced after each rename.
fn write_quarantine(
    root: &Path,
    name: &str,
    index: &Path,
    docs: &[DocumentRow],
    vectors: &[u64],
    log_bytes: u64,
) -> Result<PathBuf, ZenarError> {
    let base = root.join("quarantine");
    fs::create_dir_all(&base).map_err(io_err)?;
    let dir = next_quarantine_dir(&base, name)?;
    let index_snapshot = if index.exists() {
        copy_durably(index, &dir.join(SNAPSHOT))?;
        Some(SNAPSHOT.to_string())
    } else {
        None
    };
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        collection: name.to_string(),
        log_bytes,
        documents: docs.iter().map(quarantined).collect(),
        vectors: vectors.to_vec(),
        index_snapshot,
    };
    let bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| ZenarError::PersistenceError(e.to_string()))?;
    write_durably(&dir.join(MANIFEST), &bytes)?;
    Ok(dir)
}

/// Creates the first free `<name>-NNNN` directory. An earlier quarantine is never reused or overwritten.
fn next_quarantine_dir(base: &Path, name: &str) -> Result<PathBuf, ZenarError> {
    for n in 1..=9999u32 {
        let dir = base.join(format!("{name}-{n:04}"));
        match fs::create_dir(&dir) {
            Ok(()) => {
                sync_parent(&dir)?;
                return Ok(dir);
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io_err(e)),
        }
    }
    Err(ZenarError::PersistenceError(format!(
        "no free quarantine directory for {name:?} under {}",
        base.display()
    )))
}

fn copy_durably(src: &Path, dst: &Path) -> Result<(), ZenarError> {
    let tmp = temp_name(dst);
    fs::copy(src, &tmp).map_err(io_err)?;
    sync_file(&tmp)?;
    fs::rename(&tmp, dst).map_err(io_err)?;
    sync_parent(dst)
}

fn write_durably(dst: &Path, bytes: &[u8]) -> Result<(), ZenarError> {
    let tmp = temp_name(dst);
    {
        let mut file = File::create(&tmp).map_err(io_err)?;
        file.write_all(bytes).map_err(io_err)?;
        file.sync_all().map_err(io_err)?;
    }
    fs::rename(&tmp, dst).map_err(io_err)?;
    sync_parent(dst)
}

fn sync_file(path: &Path) -> Result<(), ZenarError> {
    OpenOptions::new()
        .write(true)
        .open(path)
        .and_then(|f| f.sync_all())
        .map_err(io_err)
}

fn temp_name(dst: &Path) -> PathBuf {
    let mut name = dst.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    dst.with_file_name(name)
}

fn quarantined(row: &DocumentRow) -> QuarantinedDocument {
    QuarantinedDocument {
        id: row.id,
        text: row.text.clone(),
        metadata: row
            .metadata
            .iter()
            .map(|(field, value)| (field.clone(), meta_json(value)))
            .collect(),
    }
}

fn meta_json(value: &MetaValue) -> Value {
    match value {
        MetaValue::Text(s) => Value::String(s.clone()),
        MetaValue::Integer(i) => Value::from(*i),
        MetaValue::Float(f) => serde_json::Number::from_f64(*f)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        MetaValue::Boolean(b) => Value::Bool(*b),
        MetaValue::Timestamp(t) => Value::String(t.to_rfc3339()),
    }
}

/// The points at which a test stops a repair, as a crash would: the repair returns an error there, and writes
/// nothing more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RepairStop {
    QuarantineWritten,
    /// After this many documents are tombstoned.
    DocumentTombstoned(usize),
    IndexSynced,
}

#[cfg(test)]
thread_local! {
    pub(crate) static STOP: std::cell::Cell<Option<RepairStop>> = const { std::cell::Cell::new(None) };
}

fn stop_at(point: RepairStop) -> Result<(), ZenarError> {
    #[cfg(test)]
    if STOP.with(|s| s.get()) == Some(point) {
        return Err(ZenarError::PersistenceError(format!(
            "repair stopped at {point:?} (test)"
        )));
    }
    let _ = point;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::Record;
    use crate::database::VectorDB;
    use std::collections::BTreeMap;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("zenar-policy-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    /// A vector of dimension 8 for each seed. The coordinates are spread out, so that a query finds its own
    /// vector first even through 4-bit quantization.
    fn v(seed: f32) -> Vec<f32> {
        (0..8)
            .map(|i| ((seed + 1.0) * (i as f32 * 0.7 + 0.3)).sin())
            .collect()
    }

    fn rec(id: u64) -> Record {
        Record {
            id,
            vector: v(id as f32),
            text: format!("doc {id}"),
            metadata: vec![],
        }
    }

    /// Creates collection "c" with the documents `ids`, flushes, and closes. Returns the directory and the log
    /// length that the flush recorded.
    fn flushed(tag: &str, ids: &[u64]) -> (PathBuf, u64) {
        let dir = temp_dir(tag);
        {
            let db = VectorDB::open(&dir).unwrap();
            let c = db.create_collection("c", Some(8), 4).unwrap();
            let batch: Vec<Record> = ids.iter().map(|&id| rec(id)).collect();
            c.add_many(&batch).unwrap();
            db.flush().unwrap();
        }
        let log_len = fs::metadata(log_path(&dir)).unwrap().len();
        (dir, log_len)
    }

    /// Puts the catalog's record of `c` back to `log_len` and `vectors`, as a crash after that flush would leave it.
    fn rewind_catalog(dir: &Path, name: &str, log_len: u64, vectors: usize) {
        let catalog = Catalog::open(&dir.join("catalog.json")).unwrap();
        catalog
            .update(name, |e| {
                e.durable_log_len = log_len;
                e.durable_vectors = vectors;
            })
            .unwrap();
    }

    fn index_path_of(dir: &Path) -> PathBuf {
        dir.join("vectors/c.zvec")
    }

    fn log_path(dir: &Path) -> PathBuf {
        dir.join("docs/c.zdocs")
    }

    /// Loads the collection's index, applies `edit`, and writes it back. The database must be closed.
    fn edit_index(dir: &Path, edit: impl FnOnce(&mut VectorStore)) {
        let path = index_path_of(dir);
        let mut store = VectorStore::load(&path, Some(8)).unwrap();
        edit(&mut store);
        store.sync(&path).unwrap();
    }

    /// Every file under `dir` except the quarantine, by relative path, with its bytes.
    fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let rel = path.strip_prefix(root).unwrap().to_path_buf();
                if rel.starts_with("quarantine") {
                    continue;
                }
                if path.is_dir() {
                    walk(root, &path, out);
                } else {
                    out.insert(rel, fs::read(&path).unwrap());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(dir, dir, &mut out);
        out
    }

    /// Opens, which must fail, and returns the error.
    fn refused(dir: &Path) -> ZenarError {
        match VectorDB::open(dir) {
            Ok(_) => panic!("open must refuse this database"),
            Err(e) => e,
        }
    }

    /// Asserts that opening refuses, that it refuses with the same error each time, and that no file changed.
    fn assert_refused_unchanged(dir: &Path) -> String {
        let before = snapshot(dir);
        let first = refused(dir).to_string();
        let second = refused(dir).to_string();
        let third = refused(dir).to_string();
        assert_eq!(first, second, "a repeated open must refuse the same way");
        assert_eq!(second, third, "a repeated open must refuse the same way");
        assert_eq!(before, snapshot(dir), "a refused open changed a file");
        first
    }

    /// Runs `f` with a repair stopped at `point`, as a crash would stop it.
    fn interrupted<T>(point: RepairStop, f: impl FnOnce() -> T) -> T {
        STOP.with(|s| s.set(Some(point)));
        let out = f();
        STOP.with(|s| s.set(None));
        out
    }

    fn quarantine_dirs(dir: &Path) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = fs::read_dir(dir.join("quarantine"))
            .map(|rd| rd.map(|e| e.unwrap().path()).collect())
            .unwrap_or_default();
        dirs.sort();
        dirs
    }

    // (a) A committed document whose vector is gone.

    #[test]
    fn a_committed_document_without_its_vector_fails_closed() {
        let (dir, _) = flushed("a1", &[1, 2, 3]);
        // The count stays at three, so the shortened-index check does not fire: vector 2 is replaced by a
        // vector that has no document.
        edit_index(&dir, |s| {
            s.remove(2);
            s.add(&v(9.0), 99).unwrap();
        });
        let message = assert_refused_unchanged(&dir);
        assert!(message.contains("\"c\""), "{message}");
        assert!(message.contains("have no vector"), "{message}");
        assert!(message.contains("ids 2"), "{message}");
        assert!(
            message.contains("c.zdocs") && message.contains("c.zvec"),
            "{message}"
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_shortened_index_fails_closed_by_the_count_check() {
        let (dir, _) = flushed("a2", &[1, 2, 3]);
        edit_index(&dir, |s| {
            s.remove(2);
        });
        let message = assert_refused_unchanged(&dir);
        assert!(
            message.contains("shorter than at its last sync"),
            "{message}"
        );
        fs::remove_dir_all(&dir).ok();
    }

    // (b) A committed delete whose vector is still in the index.

    #[test]
    fn a_vector_of_a_committed_delete_fails_closed() {
        let (dir, _) = flushed("b", &[1, 2, 3]);
        {
            let db = VectorDB::open(&dir).unwrap();
            let c = db.get_collection("c").unwrap();
            c.delete(2).unwrap();
        }
        edit_index(&dir, |s| s.add(&v(2.0), 2).unwrap());
        let message = assert_refused_unchanged(&dir);
        assert!(
            message.contains("deleted inside the committed part"),
            "{message}"
        );
        assert!(message.contains("ids 2"), "{message}");
        fs::remove_dir_all(&dir).ok();
    }

    /// A delete that stopped after its index sync and before its tombstone reached the disk. The document is
    /// committed in the log and has no vector. This used to be removed silently on reopen. It now refuses, since
    /// the policy forbids removing a committed document without an explicit repair.
    #[test]
    fn a_delete_interrupted_before_its_tombstone_fails_closed() {
        let (dir, log_len) = flushed("b2", &[1, 2, 3]);
        {
            let db = VectorDB::open(&dir).unwrap();
            let c = db.get_collection("c").unwrap();
            c.delete(2).unwrap();
        }
        // Put the log back to before the tombstone, and the catalog to the lowered count the delete recorded
        // first. The index keeps the sync that the delete made.
        let file = fs::OpenOptions::new()
            .write(true)
            .open(log_path(&dir))
            .unwrap();
        file.set_len(log_len).unwrap();
        drop(file);
        rewind_catalog(&dir, "c", log_len, 2);
        let message = assert_refused_unchanged(&dir);
        assert!(message.contains("ids 2"), "{message}");
        assert!(message.contains("have no vector"), "{message}");
        fs::remove_dir_all(&dir).ok();
    }

    // (e) Orphan vectors: inside the committed region they fail; past the recorded count they are tail.

    #[test]
    fn an_orphan_vector_past_the_recorded_count_is_an_interrupted_write() {
        let (dir, _) = flushed("e1", &[1, 2, 3]);
        edit_index(&dir, |s| s.add(&v(9.0), 9).unwrap());
        let db = VectorDB::open(&dir).unwrap();
        assert_eq!(db.recovery_report().orphaned_vectors_removed, 1);
        let c = db.get_collection("c").unwrap();
        assert_eq!(c.count().unwrap(), 3);
        assert!(c.get(9).unwrap().is_none());
        drop(c);
        drop(db);
        fs::remove_dir_all(&dir).ok();
    }

    // (f) Corrupted committed data.

    #[test]
    fn a_corrupt_committed_record_fails_closed() {
        let (dir, _) = flushed("f1", &[1, 2, 3]);
        let mut bytes = fs::read(log_path(&dir)).unwrap();
        // Inside the payload of the first record. Later records follow it, so this is damage, not a torn tail.
        bytes[12] ^= 0xff;
        fs::write(log_path(&dir), bytes).unwrap();
        let message = assert_refused_unchanged(&dir);
        assert!(message.contains("corrupt record"), "{message}");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_damaged_index_fails_closed() {
        let (dir, _) = flushed("f2", &[1, 2, 3]);
        fs::write(index_path_of(&dir), b"not an index file").unwrap();
        assert_refused_unchanged(&dir);
        fs::remove_dir_all(&dir).ok();
    }

    // (d) Duplicate ids.

    #[test]
    fn duplicate_ids_in_the_log_are_refused() {
        let (dir, _) = flushed("d1", &[1, 2]);
        let bytes = fs::read(log_path(&dir)).unwrap();
        let mut doubled = bytes.clone();
        doubled.extend_from_slice(&bytes);
        fs::write(log_path(&dir), doubled).unwrap();
        let message = assert_refused_unchanged(&dir);
        assert!(message.contains("duplicate live id"), "{message}");
        fs::remove_dir_all(&dir).ok();
    }

    // (g) Legitimate uncommitted tails.

    #[test]
    fn an_uncommitted_tail_with_vectors_recovers() {
        let (dir, log_len) = flushed("g1", &[1, 2, 3]);
        {
            let db = VectorDB::open(&dir).unwrap();
            let c = db.get_collection("c").unwrap();
            c.add_many(&[rec(4), rec(5)]).unwrap();
        }
        // A crash before the next flush: the catalog still holds the flush's lengths.
        rewind_catalog(&dir, "c", log_len, 3);
        let db = VectorDB::open(&dir).unwrap();
        assert!(
            db.recovery_report().is_clean(),
            "{:?}",
            db.recovery_report()
        );
        let c = db.get_collection("c").unwrap();
        assert_eq!(c.count().unwrap(), 5);
        assert!(c.get(4).unwrap().is_some());
        let hits = c.search(&v(4.0), 3, None).unwrap();
        assert!(hits.iter().any(|h| h.id == 4), "{hits:?}");
        drop(c);
        drop(db);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_torn_tail_is_truncated_and_nothing_committed_is_lost() {
        let (dir, log_len) = flushed("g2", &[1, 2, 3]);
        let mut bytes = fs::read(log_path(&dir)).unwrap();
        bytes.extend_from_slice(&[0x10, 0, 0, 0, 1, 2]);
        fs::write(log_path(&dir), bytes).unwrap();
        let db = VectorDB::open(&dir).unwrap();
        assert_eq!(db.get_collection("c").unwrap().count().unwrap(), 3);
        drop(db);
        assert_eq!(fs::metadata(log_path(&dir)).unwrap().len(), log_len);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_uncommitted_document_without_its_vector_is_removed() {
        let (dir, log_len) = flushed("g3", &[1, 2, 3]);
        {
            let db = VectorDB::open(&dir).unwrap();
            let c = db.get_collection("c").unwrap();
            c.add_many(&[rec(4)]).unwrap();
        }
        rewind_catalog(&dir, "c", log_len, 3);
        // The log bytes of document 4 reached the disk, its vector did not.
        edit_index(&dir, |s| {
            s.remove(4);
        });
        let db = VectorDB::open(&dir).unwrap();
        assert_eq!(db.recovery_report().orphaned_rows_removed, 1);
        assert_eq!(db.get_collection("c").unwrap().count().unwrap(), 3);
        drop(db);
        fs::remove_dir_all(&dir).ok();
    }

    // (i) Explicit repair.

    #[test]
    fn repair_quarantines_then_removes_exactly_what_it_lists() {
        let (dir, _) = flushed("i1", &[1, 2, 3, 4]);
        edit_index(&dir, |s| {
            s.remove(2);
            s.add(&v(9.0), 99).unwrap();
        });
        let index_before = fs::read(index_path_of(&dir)).unwrap();
        assert!(VectorDB::open(&dir).is_err());

        let report = repair_collection(&dir, "c").unwrap();
        assert_eq!(report.documents_removed, vec![2]);
        assert_eq!(report.vectors_removed, vec![99]);
        let quarantine = read_quarantine(report.quarantine.as_ref().unwrap()).unwrap();
        assert_eq!(quarantine.collection, "c");
        assert_eq!(quarantine.documents.len(), 1);
        assert_eq!(quarantine.documents[0].id, 2);
        assert_eq!(quarantine.documents[0].text, "doc 2");
        assert_eq!(quarantine.vectors, vec![99]);
        let snapshot_bytes = fs::read(quarantine.index_snapshot.unwrap()).unwrap();
        assert_eq!(
            snapshot_bytes, index_before,
            "the snapshot is the index as it was"
        );

        let db = VectorDB::open(&dir).expect("the repaired database opens");
        let c = db.get_collection("c").unwrap();
        assert_eq!(c.count().unwrap(), 3);
        assert!(c.get(2).unwrap().is_none());
        for id in [1, 3, 4] {
            assert!(c.get(id).unwrap().is_some(), "document {id} must survive");
        }
        let hits = c.search(&v(4.0), 1, None).unwrap();
        assert_eq!(hits[0].id, 4);
        drop(c);
        drop(db);

        let again = repair_collection(&dir, "c").unwrap();
        assert!(again.documents_removed.is_empty());
        assert!(again.vectors_removed.is_empty());
        assert_eq!(
            again.quarantine, None,
            "a clean database gets no quarantine"
        );
        assert_eq!(quarantine_dirs(&dir).len(), 1);
        fs::remove_dir_all(&dir).ok();
    }

    // (j) Interrupted repair.

    fn damaged_for_repair(tag: &str) -> PathBuf {
        let (dir, _) = flushed(tag, &[1, 2, 3, 4]);
        edit_index(&dir, |s| {
            s.remove(2);
            s.remove(3);
            s.add(&v(8.0), 98).unwrap();
            s.add(&v(9.0), 99).unwrap();
        });
        dir
    }

    #[test]
    fn repair_stopped_after_the_quarantine_repeats_cleanly() {
        let dir = damaged_for_repair("j1");
        let err = interrupted(RepairStop::QuarantineWritten, || {
            repair_collection(&dir, "c").unwrap_err()
        });
        assert!(format!("{err:?}").contains("repair stopped"));
        assert_refused_unchanged(&dir);

        let first = quarantine_dirs(&dir)[0].clone();
        let first_q = read_quarantine(&first).unwrap();
        assert_eq!(
            first_q.documents.iter().map(|d| d.id).collect::<Vec<_>>(),
            vec![2, 3]
        );
        assert_eq!(first_q.vectors, vec![98, 99]);

        let report = repair_collection(&dir, "c").unwrap();
        assert_eq!(report.documents_removed, vec![2, 3]);
        assert_eq!(report.vectors_removed, vec![98, 99]);
        assert_ne!(report.quarantine.as_ref().unwrap(), &first);
        let db = VectorDB::open(&dir).expect("clean after repeat");
        assert_eq!(db.get_collection("c").unwrap().count().unwrap(), 2);
        drop(db);
        assert_eq!(
            quarantine_dirs(&dir).len(),
            2,
            "the first quarantine is kept"
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn repair_stopped_part_way_through_the_removal_repeats_cleanly() {
        let dir = damaged_for_repair("j2");
        let err = interrupted(RepairStop::DocumentTombstoned(1), || {
            repair_collection(&dir, "c").unwrap_err()
        });
        assert!(format!("{err:?}").contains("repair stopped"));
        // Document 2 is tombstoned, document 3 is not: the open still refuses, and names what is left.
        let message = assert_refused_unchanged(&dir);
        assert!(message.contains("ids 3"), "{message}");

        let report = repair_collection(&dir, "c").unwrap();
        assert_eq!(report.documents_removed, vec![3]);
        assert_eq!(report.vectors_removed, vec![98, 99]);
        let db = VectorDB::open(&dir).expect("clean after repeat");
        let c = db.get_collection("c").unwrap();
        assert_eq!(c.count().unwrap(), 2);
        assert!(c.get(2).unwrap().is_none() && c.get(3).unwrap().is_none());
        drop(c);
        drop(db);

        // Between them, the two quarantines hold every item the repairs removed.
        let dirs = quarantine_dirs(&dir);
        assert_eq!(dirs.len(), 2);
        let first = read_quarantine(&dirs[0]).unwrap();
        let second = read_quarantine(&dirs[1]).unwrap();
        assert_eq!(
            first.documents.iter().map(|d| d.id).collect::<Vec<_>>(),
            vec![2, 3]
        );
        assert_eq!(
            second.documents.iter().map(|d| d.id).collect::<Vec<_>>(),
            vec![3]
        );
        assert_eq!(first.vectors, vec![98, 99]);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn repair_stopped_after_the_index_leaves_a_clean_database() {
        let dir = damaged_for_repair("j3");
        let err = interrupted(RepairStop::IndexSynced, || {
            repair_collection(&dir, "c").unwrap_err()
        });
        assert!(format!("{err:?}").contains("repair stopped"));
        // Every removal is on disk, and the recorded count was lowered to match. Nothing is left to refuse.
        let db = VectorDB::open(&dir).expect("opens after an interruption past the last step");
        assert!(db.recovery_report().is_clean());
        assert_eq!(db.get_collection("c").unwrap().count().unwrap(), 2);
        drop(db);

        let again = repair_collection(&dir, "c").unwrap();
        assert_eq!(again.quarantine, None);
        let dirs = quarantine_dirs(&dir);
        assert_eq!(dirs.len(), 1);
        let q = read_quarantine(&dirs[0]).unwrap();
        assert_eq!(
            q.documents.iter().map(|d| d.id).collect::<Vec<_>>(),
            vec![2, 3]
        );
        assert_eq!(q.vectors, vec![98, 99]);
        fs::remove_dir_all(&dir).ok();
    }

    // (c) Swapped ids. The format does not record which vector belongs to which document, so these are not
    // detectable. The tests record what happens today.

    #[test]
    fn swapped_ids_in_an_older_unit_are_not_detected() {
        let dir = temp_dir("k1");
        {
            let db = VectorDB::open(&dir).unwrap();
            let c = db.create_collection("c", Some(8), 4).unwrap();
            c.add_many(&[rec(1), rec(2)]).unwrap();
            db.flush().unwrap();
            c.add_many(&[rec(3), rec(4)]).unwrap();
            db.flush().unwrap();
        }
        edit_index(&dir, |s| {
            s.remove(1);
            s.remove(2);
            s.add(&v(1.0), 2).unwrap();
            s.add(&v(2.0), 1).unwrap();
        });
        let db = VectorDB::open(&dir).expect("the swap is consistent with the files, so it opens");
        assert!(db.recovery_report().is_clean());
        let c = db.get_collection("c").unwrap();
        let hits = c.search(&v(1.0), 1, None).unwrap();
        assert_eq!(
            hits[0].id, 2,
            "LIMIT: document 1's text is served with document 2's vector"
        );
        drop(c);
        drop(db);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn swapped_ids_in_the_newest_unit_are_not_detected() {
        let dir = temp_dir("k2");
        {
            let db = VectorDB::open(&dir).unwrap();
            let c = db.create_collection("c", Some(8), 4).unwrap();
            c.add_many(&[rec(1), rec(2)]).unwrap();
            db.flush().unwrap();
            c.add_many(&[rec(3), rec(4)]).unwrap();
            db.flush().unwrap();
        }
        edit_index(&dir, |s| {
            s.remove(3);
            s.remove(4);
            s.add(&v(3.0), 4).unwrap();
            s.add(&v(4.0), 3).unwrap();
        });
        let db = VectorDB::open(&dir).expect("the swap is consistent with the files, so it opens");
        assert!(db.recovery_report().is_clean());
        let c = db.get_collection("c").unwrap();
        let hits = c.search(&v(3.0), 1, None).unwrap();
        assert_eq!(
            hits[0].id, 4,
            "LIMIT: document 3's text is served with document 4's vector"
        );
        drop(c);
        drop(db);
        fs::remove_dir_all(&dir).ok();
    }
}
