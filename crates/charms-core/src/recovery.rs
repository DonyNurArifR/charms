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
use crate::error::CharmsError;
use crate::storage::VectorStore;
use crate::value::MetaValue;

/// How many ids an error message names before it says how many more there are.
const SAMPLE: usize = 5;
/// The copy of the vector index inside a quarantine.
const SNAPSHOT: &str = "index.cvec";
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
    /// The stored original vector, when the collection keeps vectors. Omitted otherwise, so quarantines of other
    /// collections are written and read as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vector: Option<Vec<f32>>,
}

/// A quarantine read back from disk.
#[derive(Debug, Clone, PartialEq)]
pub struct Quarantine {
    pub collection: String,
    pub documents: Vec<QuarantinedDocument>,
    /// The ids of the vectors the repair removed. Their values are in `index_snapshot`: Charms keeps the
    /// quantized index, not the vectors it was given, so the snapshot is the only copy of them.
    pub vectors: Vec<u64>,
    /// The index file as it was before the repair, byte for byte.
    pub index_snapshot: Option<PathBuf>,
    /// The torn tail of the log as it was before the repair: the bytes past its last valid frame, which the repair
    /// truncated. `None` when there was no torn tail.
    pub log_tail: Option<PathBuf>,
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
    /// Absent in quarantines written before the torn tail was kept, so it reads as `None`.
    #[serde(default)]
    log_tail: Option<String>,
}

/// The copy of a torn log tail inside a quarantine.
const LOG_TAIL: &str = "log-tail.bin";

/// Removes what opening refuses. Writes a quarantine first, then removes exactly the documents and vectors that
/// the quarantine lists. Not run by `VectorDB::open`. Safe to run again after an interruption: each run checks
/// the files again, and writes a new quarantine for whatever is still wrong.
///
/// The database must not be open in another handle. Returns an empty report, and writes nothing, when the
/// collection has no mismatch.
pub fn repair_collection(path: impl AsRef<Path>, name: &str) -> Result<RepairReport, CharmsError> {
    let root = crate::database::absolute(path.as_ref())?;
    let _lock = crate::database::acquire_lock(&root)?;
    let catalog = Catalog::open(&root.join("catalog.json"))?;
    let entry = catalog
        .get(name)?
        .ok_or_else(|| CharmsError::CollectionNotFound(name.to_string()))?;
    // Everything up to the quarantine only reads. The first write is the quarantine, so nothing that is later
    // removed or changed can be lost before it is on disk.
    let settled = crate::database::settle_plan(&root, name, &entry)?;
    let committed_len = settled.unwrap_or(entry.durable_log_len);

    let log = crate::database::docs_path(&root, name);
    let index = crate::database::index_path(&root, name);
    if !log.exists() {
        return Err(CharmsError::RecoveryError(format!(
            "collection {name:?}: the document log {} is missing. Repair does not recreate it",
            log.display()
        )));
    }
    let mut docs = DocStore::open_unchecked(&log, entry.schema()?, committed_len)?;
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

    // The quarantine is the first write. It holds the torn tail too: the bytes past the last valid frame, which the
    // truncation below removes. Nothing below runs unless the quarantine is complete.
    let rows = docs.fetch(&documents)?;
    let dir = write_quarantine(&root, name, &index, &rows, &vectors, &docs)?;
    stop_at(RepairStop::QuarantineWritten)?;

    // Destructive steps, now that the quarantine is complete: settle an interrupted compaction, drop the stale
    // catalog temporary, and remove the torn tail.
    crate::database::settle_apply(&root, &catalog, name, settled)?;
    catalog.clear_stale_temp();
    docs.truncate_torn_tail()?;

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
    store.sync(Some(&index))?;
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
pub fn read_quarantine(dir: impl AsRef<Path>) -> Result<Quarantine, CharmsError> {
    let dir = dir.as_ref();
    let bytes = fs::read(dir.join(MANIFEST)).map_err(io_err)?;
    let manifest: Manifest = serde_json::from_slice(&bytes).map_err(|e| {
        CharmsError::RecoveryError(format!(
            "quarantine {}: unreadable manifest: {e}",
            dir.display()
        ))
    })?;
    if manifest.version != MANIFEST_VERSION {
        return Err(CharmsError::RecoveryError(format!(
            "quarantine {}: manifest version {} is not {MANIFEST_VERSION}",
            dir.display(),
            manifest.version
        )));
    }
    let index_snapshot = match manifest.index_snapshot {
        Some(file) => {
            let path = dir.join(&file);
            if !path.exists() {
                return Err(CharmsError::RecoveryError(format!(
                    "quarantine {}: the index snapshot {file} is missing",
                    dir.display()
                )));
            }
            Some(path)
        }
        None => None,
    };
    let log_tail = match manifest.log_tail {
        Some(file) => {
            let path = dir.join(&file);
            if !path.exists() {
                return Err(CharmsError::RecoveryError(format!(
                    "quarantine {}: the log tail {file} is missing",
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
        log_tail,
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
    log: &DocStore,
) -> Result<PathBuf, CharmsError> {
    let base = root.join("quarantine");
    fs::create_dir_all(&base).map_err(io_err)?;
    // The new `quarantine` entry in the database directory must be durable before anything is written into it.
    sync_parent(&base)?;
    let dir = next_quarantine_dir(&base, name)?;
    let index_snapshot = if index.exists() {
        copy_durably(index, &dir.join(SNAPSHOT))?;
        Some(SNAPSHOT.to_string())
    } else {
        None
    };
    // The torn tail is streamed from the log in chunks, so the copy holds a bounded buffer however long the tail is.
    let log_tail = if log.has_torn_tail() {
        let path = dir.join(LOG_TAIL);
        let tmp = temp_name(&path);
        {
            let mut file = File::create(&tmp).map_err(io_err)?;
            log.copy_torn_tail(&mut file)?;
            file.sync_all().map_err(io_err)?;
        }
        fs::rename(&tmp, &path).map_err(io_err)?;
        sync_parent(&path)?;
        Some(LOG_TAIL.to_string())
    } else {
        None
    };
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        collection: name.to_string(),
        log_bytes: log.log_len(),
        documents: docs
            .iter()
            .map(|row| Ok(quarantined(row, log.vector_of(row.id)?)))
            .collect::<Result<Vec<_>, CharmsError>>()?,
        vectors: vectors.to_vec(),
        index_snapshot,
        log_tail,
    };
    let bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| CharmsError::PersistenceError(e.to_string()))?;
    write_durably(&dir.join(MANIFEST), &bytes)?;
    Ok(dir)
}

/// Creates the first free `<name>-NNNN` directory. An earlier quarantine is never reused or overwritten.
fn next_quarantine_dir(base: &Path, name: &str) -> Result<PathBuf, CharmsError> {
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
    Err(CharmsError::PersistenceError(format!(
        "no free quarantine directory for {name:?} under {}",
        base.display()
    )))
}

fn copy_durably(src: &Path, dst: &Path) -> Result<(), CharmsError> {
    let tmp = temp_name(dst);
    fs::copy(src, &tmp).map_err(io_err)?;
    sync_file(&tmp)?;
    fs::rename(&tmp, dst).map_err(io_err)?;
    sync_parent(dst)
}

fn write_durably(dst: &Path, bytes: &[u8]) -> Result<(), CharmsError> {
    let tmp = temp_name(dst);
    {
        let mut file = File::create(&tmp).map_err(io_err)?;
        file.write_all(bytes).map_err(io_err)?;
        file.sync_all().map_err(io_err)?;
    }
    fs::rename(&tmp, dst).map_err(io_err)?;
    sync_parent(dst)
}

fn sync_file(path: &Path) -> Result<(), CharmsError> {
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

fn quarantined(row: &DocumentRow, vector: Option<Vec<f32>>) -> QuarantinedDocument {
    QuarantinedDocument {
        id: row.id,
        text: row.text.clone(),
        metadata: row
            .metadata
            .iter()
            .map(|(field, value)| (field.clone(), meta_json(value)))
            .collect(),
        vector,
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

fn stop_at(point: RepairStop) -> Result<(), CharmsError> {
    #[cfg(test)]
    if STOP.with(|s| s.get()) == Some(point) {
        return Err(CharmsError::PersistenceError(format!(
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
        let dir = std::env::temp_dir().join(format!("charms-policy-{tag}-{}", std::process::id()));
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
        dir.join("vectors/c.cvec")
    }

    fn log_path(dir: &Path) -> PathBuf {
        dir.join("docs/c.cdocs")
    }

    /// Loads the collection's index, applies `edit`, and writes it back. The database must be closed.
    fn edit_index(dir: &Path, edit: impl FnOnce(&mut VectorStore)) {
        let path = index_path_of(dir);
        let mut store = VectorStore::load(&path, Some(8)).unwrap();
        edit(&mut store);
        store.sync(Some(&path)).unwrap();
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
    fn refused(dir: &Path) -> CharmsError {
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
            message.contains("c.cdocs") && message.contains("c.cvec"),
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

    /// The quarantine of a collection that keeps vectors holds each removed document's original vector, so the
    /// repair can be undone by adding the document back.
    #[test]
    fn repair_quarantines_the_removed_documents_vector_when_vectors_are_kept() {
        let dir = temp_dir("repair-kept-vectors");
        {
            let db = VectorDB::open(&dir).unwrap();
            let c = db.create_collection_with("c", Some(8), 4, true).unwrap();
            let batch: Vec<Record> = [1u64, 2, 3, 4].iter().map(|&id| rec(id)).collect();
            c.add_many(&batch).unwrap();
            db.flush().unwrap();
        }
        edit_index(&dir, |s| {
            s.remove(2);
            s.add(&v(9.0), 99).unwrap();
        });
        assert!(VectorDB::open(&dir).is_err());

        let report = repair_collection(&dir, "c").unwrap();
        assert_eq!(report.documents_removed, vec![2]);
        let quarantine = read_quarantine(report.quarantine.as_ref().unwrap()).unwrap();
        assert_eq!(quarantine.documents.len(), 1);
        assert_eq!(quarantine.documents[0].id, 2);
        assert_eq!(
            quarantine.documents[0].vector.as_deref(),
            Some(v(2.0).as_slice()),
            "the quarantine must hold the removed document's original vector"
        );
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

    /// A stop right after the quarantine leaves every file as it was: the torn tail is still in the log, and the
    /// catalog and the index are unchanged. The quarantine holds the torn tail, so the later truncation loses nothing.
    #[test]
    fn repair_writes_the_quarantine_before_truncating_the_torn_tail() {
        let (dir, log_len) = flushed("l1a", &[1, 2, 3, 4]);
        edit_index(&dir, |s| {
            s.remove(2);
            s.add(&v(9.0), 99).unwrap();
        });
        let torn = [0x10u8, 0, 0, 0, 1, 2, 3];
        let mut bytes = fs::read(log_path(&dir)).unwrap();
        bytes.extend_from_slice(&torn);
        fs::write(log_path(&dir), bytes).unwrap();
        let before = snapshot(&dir);
        let err = interrupted(RepairStop::QuarantineWritten, || {
            repair_collection(&dir, "c").unwrap_err()
        });
        assert!(err.to_string().contains("repair stopped"), "{err}");
        assert_eq!(
            snapshot(&dir),
            before,
            "a stop after the quarantine changed a file"
        );

        let dirs = quarantine_dirs(&dir);
        assert_eq!(dirs.len(), 1);
        let q = read_quarantine(&dirs[0]).unwrap();
        let kept = fs::read(q.log_tail.expect("the torn tail is in the quarantine")).unwrap();
        assert_eq!(kept, torn);

        // The repair then finishes: the torn tail is gone, and only the tombstone of document 2 follows the log.
        let report = repair_collection(&dir, "c").unwrap();
        assert_eq!(report.documents_removed, vec![2]);
        // A DEL frame is 8 bytes of header and 9 of payload.
        assert_eq!(fs::metadata(log_path(&dir)).unwrap().len(), log_len + 17);
        fs::remove_dir_all(&dir).ok();
    }

    /// A stop right after the quarantine leaves an interrupted compaction pending, and its temporary log in place.
    /// Settling it is a destructive step, so it waits for the quarantine.
    #[test]
    fn repair_writes_the_quarantine_before_settling_a_compaction() {
        let (dir, log_len) = flushed("l1b", &[1, 2, 3, 4]);
        edit_index(&dir, |s| {
            s.remove(2);
            s.add(&v(9.0), 99).unwrap();
        });
        // An interrupted compaction: the catalog recorded a new length, and the log is the length before it.
        let catalog = Catalog::open(&dir.join("catalog.json")).unwrap();
        catalog
            .update("c", |e| {
                e.durable_log_len = log_len + 10;
                e.compaction_pending = Some(log_len);
            })
            .unwrap();
        drop(catalog);
        let stale_temp = dir.join("docs").join("c.log.compact.999-0");
        fs::write(&stale_temp, b"stale").unwrap();
        let before = snapshot(&dir);
        let err = interrupted(RepairStop::QuarantineWritten, || {
            repair_collection(&dir, "c").unwrap_err()
        });
        assert!(err.to_string().contains("repair stopped"), "{err}");
        assert_eq!(
            snapshot(&dir),
            before,
            "a stop after the quarantine settled the compaction"
        );
        assert!(stale_temp.exists());

        repair_collection(&dir, "c").unwrap();
        assert!(!stale_temp.exists(), "settling removes the temporary logs");
        let db = VectorDB::open(&dir).expect("opens after the repair");
        assert_eq!(db.get_collection("c").unwrap().count().unwrap(), 3);
        drop(db);
        fs::remove_dir_all(&dir).ok();
    }

    /// A torn tail longer than the copy buffer is quarantined whole. The tail here is what a length field inflated past
    /// the end of the file leaves behind: the frame reads as torn, and everything after it is the tail.
    #[test]
    fn a_torn_tail_larger_than_the_copy_buffer_is_quarantined_whole() {
        let (dir, log_len) = flushed("l1c", &[1, 2, 3, 4]);
        edit_index(&dir, |s| {
            s.remove(2);
            s.add(&v(9.0), 99).unwrap();
        });
        let size = 3 * crate::docstore::TORN_COPY_CHUNK + 1234;
        let mut tail = Vec::with_capacity(size);
        tail.extend_from_slice(&0x7fff_fff0u32.to_le_bytes());
        tail.extend_from_slice(&[0x5a; 4]);
        tail.extend((8..size).map(|i| (i % 251) as u8));
        let mut bytes = fs::read(log_path(&dir)).unwrap();
        bytes.extend_from_slice(&tail);
        fs::write(log_path(&dir), bytes).unwrap();

        let report = repair_collection(&dir, "c").unwrap();
        let q = read_quarantine(report.quarantine.as_ref().unwrap()).unwrap();
        let kept = fs::read(q.log_tail.expect("the torn tail is quarantined")).unwrap();
        assert_eq!(
            kept.len(),
            tail.len(),
            "the quarantine holds the whole tail"
        );
        assert!(kept == tail, "the quarantined bytes differ from the tail");
        // Only the tombstone of document 2 follows the committed log now.
        assert_eq!(fs::metadata(log_path(&dir)).unwrap().len(), log_len + 17);
        fs::remove_dir_all(&dir).ok();
    }

    /// The copy of a torn tail is bounded: it reads the tail in chunks, and returns the bytes it copied.
    #[test]
    fn copying_a_long_torn_tail_takes_several_bounded_chunks() {
        let (dir, log_len) = flushed("l1d", &[1, 2]);
        let size = 2 * crate::docstore::TORN_COPY_CHUNK + 7;
        let mut bytes = fs::read(log_path(&dir)).unwrap();
        // A frame whose length runs past the end of the file, so the tail is torn rather than corrupt.
        let mut tail: Vec<u8> = (0..size).map(|i| (i % 199) as u8 | 1).collect();
        tail[..4].copy_from_slice(&0x7fff_fff0u32.to_le_bytes());
        bytes.extend_from_slice(&tail);
        fs::write(log_path(&dir), bytes).unwrap();
        let docs = DocStore::open_unchecked(&log_path(&dir), vec![], log_len).unwrap();
        assert!(docs.has_torn_tail());
        let mut out = Vec::new();
        let copied = docs.copy_torn_tail(&mut out).unwrap();
        assert_eq!(copied, size as u64);
        assert!(out == tail);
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

// Regression tests from the recovery review (REV6).
#[cfg(test)]
mod review_regressions {
    use crate::collection::Record;
    use crate::database::VectorDB;
    use crate::value::MetaValue;
    use std::fs;
    use std::path::{Path, PathBuf};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("charms-rev6-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }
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
    fn copy_tree(src: &Path, dst: &Path) {
        fs::create_dir_all(dst).unwrap();
        for e in fs::read_dir(src).unwrap() {
            let e = e.unwrap();
            let to = dst.join(e.file_name());
            if e.path().is_dir() {
                copy_tree(&e.path(), &to)
            } else {
                fs::copy(e.path(), &to).unwrap();
            }
        }
    }
    fn files(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        fn walk(root: &Path, d: &Path, out: &mut std::collections::BTreeMap<PathBuf, Vec<u8>>) {
            for e in fs::read_dir(d).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    walk(root, &p, out)
                } else {
                    out.insert(
                        p.strip_prefix(root).unwrap().to_path_buf(),
                        fs::read(&p).unwrap(),
                    );
                }
            }
        }
        let mut out = Default::default();
        walk(dir, dir, &mut out);
        out
    }

    /// R3, two phases: collection "a" has a torn tail that a normal open would truncate, collection "b" is damaged.
    /// The refused open must leave a's log as it was.
    #[test]
    fn r3_refusal_leaves_a_healthy_collections_torn_tail_alone() {
        let dir = temp_dir("r3");
        {
            let db = VectorDB::open(&dir).unwrap();
            let a = db.create_collection("a", Some(8), 4).unwrap();
            a.add_many(&[rec(1), rec(2)]).unwrap();
            let b = db.create_collection("b", Some(8), 4).unwrap();
            b.add_many(&[rec(1), rec(2), rec(3)]).unwrap();
            db.flush().unwrap();
        }
        // a: a torn tail. b: document 2 loses its vector and a stray vector takes its place (count unchanged).
        let mut log = fs::read(dir.join("docs/a.cdocs")).unwrap();
        log.extend_from_slice(&[0x10, 0, 0, 0, 1, 2]);
        fs::write(dir.join("docs/a.cdocs"), log).unwrap();
        let ipath = dir.join("vectors/b.cvec");
        let mut store = crate::storage::VectorStore::load(&ipath, Some(8)).unwrap();
        store.remove(2);
        store.add(&v(9.0), 99).unwrap();
        store.sync(Some(&ipath)).unwrap();
        drop(store);
        let before = files(&dir);
        let dirs_before: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        for _ in 0..3 {
            assert!(VectorDB::open(&dir).is_err());
        }
        let after = files(&dir);
        let a_len_before = before[&PathBuf::from("docs/a.cdocs")].len();
        let a_len_after = after[&PathBuf::from("docs/a.cdocs")].len();
        eprintln!(
            "a.cdocs {a_len_before} -> {a_len_after} bytes; files identical: {}",
            before == after
        );
        let _ = dirs_before;
        assert_eq!(before, after, "a refused open changed a file");
        fs::remove_dir_all(&dir).ok();
    }

    /// H2: `add_many` returns after both files are synced, so its documents are recorded as committed. An index
    /// restored from before those adds is shorter than the recorded vector count, so opening must refuse it.
    /// It must not open with those documents silently removed.
    #[test]
    fn h2_acknowledged_adds_after_the_last_flush_are_not_silently_removed() {
        let dir = temp_dir("r1");
        let image = temp_dir("r1-image");
        let db = VectorDB::open(&dir).unwrap();
        let c = db.create_collection("c", Some(8), 4).unwrap();
        c.add_many(&[rec(1), rec(2), rec(3)]).unwrap();
        db.flush().unwrap();
        let old_index = fs::read(dir.join("vectors/c.cvec")).unwrap();
        c.add_many(&[rec(4), rec(5), rec(6), rec(7), rec(8)])
            .unwrap(); // acknowledged, synced
        copy_tree(&dir, &image); // what a crash (or a backup) leaves
        drop(c);
        drop(db);
        fs::write(image.join("vectors/c.cvec"), old_index).unwrap(); // index from before the five adds
        let opened = VectorDB::open(&image);
        match &opened {
            Ok(db) => {
                let c = db.get_collection("c").unwrap();
                eprintln!(
                    "opened; count={} report={:?}",
                    c.count().unwrap(),
                    db.recovery_report()
                );
            }
            Err(e) => eprintln!("refused: {e}"),
        }
        assert!(
            opened.is_err(),
            "an index shorter than the synced vectors must refuse, not drop acknowledged documents"
        );
        fs::remove_dir_all(&dir).ok();
        fs::remove_dir_all(&image).ok();
    }

    /// H2: a corrupted length field in a group that was already synced must not read as a torn tail. Each
    /// `add_many` records its lengths, so the corrupted frame lies inside the recorded region and opening refuses.
    /// Before the fix it read as a torn payload, and documents 4 to 6 were truncated without any error.
    #[test]
    fn h2_a_corrupt_length_in_a_synced_group_is_refused_not_truncated() {
        let dir = temp_dir("r1b");
        let image = temp_dir("r1b-image");
        let db = VectorDB::open(&dir).unwrap();
        let c = db.create_collection("c", Some(8), 4).unwrap();
        c.add_many(&[rec(1), rec(2), rec(3)]).unwrap();
        db.flush().unwrap();
        let flushed_len = fs::metadata(dir.join("docs/c.cdocs")).unwrap().len() as usize;
        c.add_many(&[rec(4)]).unwrap();
        c.add_many(&[rec(5)]).unwrap();
        c.add_many(&[rec(6)]).unwrap();
        copy_tree(&dir, &image);
        drop(c);
        drop(db);
        let mut log = fs::read(image.join("docs/c.cdocs")).unwrap();
        log[flushed_len..flushed_len + 4].copy_from_slice(&0x7fff_fff0u32.to_le_bytes()); // doc 4's frame length
        fs::write(image.join("docs/c.cdocs"), log).unwrap();
        let opened = VectorDB::open(&image);
        match &opened {
            Ok(db) => {
                let c = db.get_collection("c").unwrap();
                eprintln!(
                    "opened; count={} report={:?}",
                    c.count().unwrap(),
                    db.recovery_report()
                );
            }
            Err(e) => eprintln!("refused: {e}"),
        }
        assert!(
            opened.is_err(),
            "a corrupt frame inside the recorded length must refuse, not truncate documents 4 to 6"
        );
        fs::remove_dir_all(&dir).ok();
        fs::remove_dir_all(&image).ok();
    }

    /// New with P0-A: `Drop for Collection` now writes the catalog. A handle that outlives its database holds the
    /// old in-memory catalog and rewrites the whole file from it. Here the new instance extended the schema.
    #[test]
    fn l2_a_stale_handle_must_not_rewrite_the_catalog() {
        let dir = temp_dir("stale-catalog");
        let db1 = VectorDB::open(&dir).unwrap();
        let c1 = db1.create_collection("a", Some(8), 4).unwrap();
        c1.add_many(&[rec(1)]).unwrap();
        db1.flush().unwrap();
        drop(db1); // c1 is still held, as a Python handle would be

        let db2 = VectorDB::open(&dir).unwrap();
        let c2 = db2.get_collection("a").unwrap();
        c2.add_many(&[Record {
            id: 2,
            vector: v(2.0),
            text: "two".into(),
            metadata: vec![("tag".into(), MetaValue::Text("x".into()))],
        }])
        .unwrap();
        db2.flush().unwrap();
        let catalog_before = fs::read_to_string(dir.join("catalog.json")).unwrap();
        drop(c2);
        drop(db2);
        drop(c1); // the stale handle's Drop
        let catalog_after = fs::read_to_string(dir.join("catalog.json")).unwrap();
        eprintln!(
            "catalog changed by the stale handle: {}",
            catalog_before != catalog_after
        );
        let third = VectorDB::open(&dir);
        match &third {
            Ok(db) => eprintln!(
                "third open ok: count={}",
                db.get_collection("a").unwrap().count().unwrap()
            ),
            Err(e) => eprintln!("third open FAILS: {e}"),
        }
        assert!(catalog_before.contains("tag"));
        assert_eq!(
            catalog_before, catalog_after,
            "a closed handle rewrote catalog.json"
        );
        assert!(third.is_ok());
        fs::remove_dir_all(&dir).ok();
    }

    /// The same, after drop_collection and a re-create: the old handle's lengths land on the new collection's entry.
    #[test]
    fn l2_a_stale_handle_must_not_overwrite_a_recreated_collections_lengths() {
        let dir = temp_dir("stale-lengths");
        let db = VectorDB::open(&dir).unwrap();
        let old = db.create_collection("a", Some(8), 4).unwrap();
        let many: Vec<Record> = (1..=200).map(rec).collect();
        old.add_many(&many).unwrap(); // synced: unsynced == 0
        db.drop_collection("a").unwrap();
        let new = db.create_collection("a", Some(8), 4).unwrap();
        new.add_many(&[rec(1)]).unwrap();
        db.flush().unwrap();
        drop(new);
        drop(db);
        drop(old); // the stale handle's Drop, after the database is gone
        let reopened = VectorDB::open(&dir);
        match &reopened {
            Ok(db) => eprintln!(
                "reopen ok: count={}",
                db.get_collection("a").unwrap().count().unwrap()
            ),
            Err(e) => eprintln!("reopen FAILS: {e}"),
        }
        assert!(
            reopened.is_ok(),
            "the stale handle broke the recreated collection"
        );
        fs::remove_dir_all(&dir).ok();
    }
}
