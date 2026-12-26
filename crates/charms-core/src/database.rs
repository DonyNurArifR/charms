use std::collections::HashMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use crate::catalog::{Catalog, Entry};
use crate::collection::{Collection, RecoveryReport, VectorStorage};
use crate::docstore::{DocStore, io_err, sync_parent};
use crate::error::CharmsError;
use crate::names::validate_collection_name;
use crate::recovery;
use crate::storage::{VectorStore, validate_dimension};

/// Bit widths TurboVec supports (spec section 88).
const BIT_WIDTHS: [usize; 3] = [2, 3, 4];

/// How hard commits are made durable (spec section 86).
///
/// * `Normal` (default): the index and the document log are synced at each sync boundary
///   (every 1000 adds) and by `flush()`. Adds after the last boundary can be lost on power failure.
/// * `Full`: every add syncs the index and the log before returning. Power-safe per add, at a
///   much lower ingest rate (see docs/BENCHMARKS.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MetadataSync {
    #[default]
    Normal,
    Full,
}

/// An embedded, single-writer Charms database rooted at a directory.
///
/// Layout:
/// ```text
/// <root>/LOCK                 advisory lock held while the database is open
/// <root>/catalog.json        collections: dimension, bit width, metadata schema
/// <root>/docs/<name>.cvec     document store (text and metadata), with its indexes in memory
/// <root>/vectors/<name>.cvec   vector index (TurboVec) for each collection
/// ```
pub struct VectorDB {
    root: PathBuf,
    /// `None` for an in-memory database, which has no directory to lock.
    _lock: Option<File>,
    /// True for a database in memory: no files, no lock, nothing to recover.
    memory: bool,
    catalog: Arc<Catalog>,
    durable: bool,
    collections: RwLock<HashMap<String, Arc<Collection>>>,
    recovery: RecoveryReport,
}

impl Drop for VectorDB {
    /// Flushes and closes every collection. Errors cannot be reported from drop; `flush()` before
    /// closing reports them. Handles that outlive the database then fail instead of writing.
    fn drop(&mut self) {
        if let Ok(collections) = self.collections.get_mut() {
            for collection in collections.values() {
                let _ = collection.flush();
                collection.close();
                // A build thread holds its collection, and writes files of this database. The database does not end
                // until those threads have ended, so no build outlives it, and none writes into a later open.
                collection.shutdown_compaction();
            }
        }
    }
}

impl VectorDB {
    /// A database that lives only in memory. Nothing is written to disk, and nothing is recovered, so its data is
    /// gone when the handle is dropped. Used where there is no file system, such as the browser build.
    pub fn in_memory() -> Self {
        Self {
            root: PathBuf::new(),
            _lock: None,
            memory: true,
            catalog: Arc::new(Catalog::in_memory()),
            durable: false,
            collections: RwLock::new(HashMap::new()),
            recovery: RecoveryReport::default(),
        }
    }

    /// Opens (or creates) a database with the default `MetadataSync::Normal`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, CharmsError> {
        Self::open_with(path, MetadataSync::default())
    }

    /// Opens (or creates) a database. Fails with `DatabaseLocked` if another process, or
    /// another handle in this process, already has it open.
    pub fn open_with(path: impl AsRef<Path>, sync: MetadataSync) -> Result<Self, CharmsError> {
        let root = absolute(path.as_ref())?;
        fs::create_dir_all(root.join("vectors")).map_err(io_err)?;
        fs::create_dir_all(root.join("docs")).map_err(io_err)?;
        let lock = acquire_lock(&root)?;
        let catalog = Arc::new(Catalog::open(&root.join("catalog.json"))?);
        let durable = sync == MetadataSync::Full;
        let moves = legacy_moves(&root, &catalog.names()?)?;

        // Phase one checks every collection without writing. It reads legacy files where they are, so a refused open
        // leaves every file as it was, including the files of collections that passed.
        let mut planned = plan_all(&root, &catalog)?;

        // Phase two runs once every collection has passed. Legacy files are renamed, and the collections are planned
        // again against the new names. Then interrupted compactions are settled, torn tails removed, and the tails of
        // interrupted writes repaired.
        if !moves.is_empty() {
            apply_legacy_moves(&moves)?;
            planned = plan_all(&root, &catalog)?;
        }
        catalog.clear_stale_temp();
        let mut collections = HashMap::new();
        let mut recovery = RecoveryReport::default();
        for plan in planned {
            let name = plan.name.clone();
            settle_apply(&root, &catalog, &name, plan.settled)?;
            let docs = if plan.docs_missing {
                DocStore::create(&docs_path(&root, &name), plan.schema.clone())?
            } else {
                let mut docs = plan.docs;
                docs.truncate_torn_tail()?;
                docs
            };
            let collection = Arc::new(Collection::new(
                &name,
                Some(plan.index_path),
                Arc::clone(&catalog),
                plan.store,
                docs,
                durable,
                keep_mode(plan.keep_vectors, plan.vector_storage),
            ));
            collection.set_self_ref();
            let report = collection.reconcile_on_open()?;
            recovery.orphaned_rows_removed += report.orphaned_rows_removed;
            recovery.orphaned_vectors_removed += report.orphaned_vectors_removed;
            collections.insert(name, collection);
        }

        Ok(Self {
            root,
            _lock: Some(lock),
            memory: false,
            catalog,
            durable,
            collections: RwLock::new(collections),
            recovery,
        })
    }

    pub fn path(&self) -> &Path {
        &self.root
    }

    /// Repairs performed when the database was opened.
    pub fn recovery_report(&self) -> RecoveryReport {
        self.recovery
    }

    /// Creates a collection. With `dimension: None` the dimension is taken from the first add.
    /// `bit_width` must be 2, 3 or 4.
    pub fn create_collection(
        &self,
        name: &str,
        dimension: Option<usize>,
        bit_width: usize,
    ) -> Result<Arc<Collection>, CharmsError> {
        self.create_collection_with(name, dimension, bit_width, false)
    }

    /// Like `create_collection`. With `keep_vectors`, every document also stores its original float vector, and a
    /// search reranks its candidates by exact inner product. This costs about 8 times the memory of the quantized
    /// index (4 bytes per dimension against `bit_width / 8` bytes), plus the document log.
    pub fn create_collection_with(
        &self,
        name: &str,
        dimension: Option<usize>,
        bit_width: usize,
        keep_vectors: bool,
    ) -> Result<Arc<Collection>, CharmsError> {
        self.create_collection_with_storage(
            name,
            dimension,
            bit_width,
            keep_vectors,
            VectorStorage::Float32,
        )
    }

    /// Like `create_collection_with`, and also chooses how kept vectors are stored. `Quantized8` stores 8-bit codes,
    /// about a quarter of the float32 size, and needs `keep_vectors`: without it there are no vectors to store.
    pub fn create_collection_with_storage(
        &self,
        name: &str,
        dimension: Option<usize>,
        bit_width: usize,
        keep_vectors: bool,
        vector_storage: VectorStorage,
    ) -> Result<Arc<Collection>, CharmsError> {
        if vector_storage == VectorStorage::Quantized8 && !keep_vectors {
            return Err(CharmsError::InvalidConfig(
                "8-bit vector storage needs keep_vectors: there are no vectors to store".into(),
            ));
        }
        validate_collection_name(name)?;
        if let Some(dim) = dimension {
            validate_dimension(dim)?;
        }
        if !BIT_WIDTHS.contains(&bit_width) {
            return Err(CharmsError::InvalidConfig(format!(
                "bit_width must be 2, 3 or 4, got {bit_width}"
            )));
        }
        let mut collections = self.collections.write().map_err(|_| lock_poisoned())?;
        if collections.contains_key(name) {
            return Err(CharmsError::CollectionAlreadyExists(name.to_string()));
        }

        let store = match dimension {
            Some(dim) => VectorStore::new(dim, bit_width)?,
            None => VectorStore::new_lazy(bit_width)?,
        };
        self.catalog.insert(Entry {
            durable_log_len: 0,
            durable_vectors: 0,
            compaction_pending: None,
            name: name.to_string(),
            dimension,
            bit_width,
            fields: Vec::new(),
            keep_vectors,
            vector_storage,
        })?;
        let (docs, index_file) = if self.memory {
            (DocStore::memory(Vec::new()), None)
        } else {
            // A log left behind by an interrupted create would block this one. The catalog did not
            // list the collection, so the file holds nothing that was acknowledged.
            let log = docs_path(&self.root, name);
            if log.exists() {
                fs::remove_file(&log).map_err(io_err)?;
            }
            // The same goes for a vector index left behind by an interrupted drop. Loading it would
            // bring back the old collection's vectors, and reconciliation would then have to remove them.
            let index = index_path(&self.root, name);
            if index.exists() {
                fs::remove_file(&index).map_err(io_err)?;
            }
            let docs = match DocStore::create(&log, Vec::new()) {
                Ok(docs) => docs,
                Err(e) => {
                    let _ = self.catalog.remove(name);
                    return Err(e);
                }
            };
            (docs, Some(index_path(&self.root, name)))
        };

        let collection = Arc::new(Collection::new(
            name,
            index_file,
            Arc::clone(&self.catalog),
            store,
            docs,
            self.durable,
            keep_mode(keep_vectors, vector_storage),
        ));
        collection.set_self_ref();
        // A new index file is written only when the dimension is known. A lazy index has no
        // dimension to write until its first add.
        if dimension.is_some() {
            collection.persist()?;
        }
        collections.insert(name.to_string(), Arc::clone(&collection));
        Ok(collection)
    }

    pub fn get_collection(&self, name: &str) -> Result<Arc<Collection>, CharmsError> {
        self.collections
            .read()
            .map_err(|_| lock_poisoned())?
            .get(name)
            .cloned()
            .ok_or_else(|| CharmsError::CollectionNotFound(name.to_string()))
    }

    pub fn list_collections(&self) -> Result<Vec<String>, CharmsError> {
        let mut names: Vec<String> = self
            .collections
            .read()
            .map_err(|_| lock_poisoned())?
            .keys()
            .cloned()
            .collect();
        names.sort();
        Ok(names)
    }

    /// Makes every collection's adds durable.
    pub fn flush(&self) -> Result<(), CharmsError> {
        let collections: Vec<Arc<Collection>> = self
            .collections
            .read()
            .map_err(|_| lock_poisoned())?
            .values()
            .cloned()
            .collect();
        collections.iter().try_for_each(|c| c.flush())
    }

    /// Deletes a collection, its documents and its vector file.
    pub fn drop_collection(&self, name: &str) -> Result<(), CharmsError> {
        let mut collections = self.collections.write().map_err(|_| lock_poisoned())?;
        let Some(collection) = collections.remove(name) else {
            return Err(CharmsError::CollectionNotFound(name.to_string()));
        };
        // Close the handle before its files go, so a write through it cannot recreate them. Then stop any build, so
        // that none writes a temporary log after the files are gone.
        collection.close();
        collection.shutdown_compaction();
        self.catalog.remove(name)?;
        if self.memory {
            return Ok(());
        }
        remove_compaction_temps(&self.root, name);
        for path in [docs_path(&self.root, name), index_path(&self.root, name)] {
            if path.exists() {
                fs::remove_file(&path).map_err(io_err)?;
            }
        }
        sync_parent(&self.root.join("docs"))?;
        Ok(())
    }
}

/// Settles a compaction that did not finish, by the rules of docs/R3.md, section 5. The temporary log is
/// removed: it is never the log. If a pending record exists, the log's length says which side of the rename
/// the crash was on:
///
/// - the new length: the rename happened. The pending record is cleared.
/// - the old length: the rename did not happen, or was undone. The recorded length goes back to the old
///   length, and the pending record is cleared.
/// - any other length, or no log: the log was changed outside Charms. Opening refuses.
pub(crate) fn settle_plan(
    root: &Path,
    name: &str,
    entry: &Entry,
) -> Result<Option<u64>, CharmsError> {
    let Some(old_len) = entry.compaction_pending else {
        return Ok(None);
    };
    let log = docs_path(root, name);
    let file_len = fs::metadata(&log)
        .map_err(|_| {
            CharmsError::RecoveryError(format!(
                "collection {name:?}: a compaction was interrupted and the log is missing"
            ))
        })?
        .len();
    let settled = if file_len == entry.durable_log_len {
        entry.durable_log_len
    } else if file_len == old_len {
        old_len
    } else {
        return Err(CharmsError::RecoveryError(format!(
            "collection {name:?}: a compaction was interrupted, and the log is {file_len} bytes, which is \
             neither the compacted length {} nor the length before it, {old_len}. The log was changed \
             outside Charms",
            entry.durable_log_len
        )));
    };
    Ok(Some(settled))
}

/// Removes every temporary compacted log of a collection: `<name>.log.compact` and the unique names that builds use
/// (`<name>.log.compact.<pid>-<seq>`). They are never the log. Opening holds the database lock, and a closed database
/// has no build left (`VectorDB::drop` waits for them), so no file removed here is in use.
pub(crate) fn remove_compaction_temps(root: &Path, name: &str) {
    let prefix = format!("{name}.log.compact");
    let Ok(entries) = fs::read_dir(root.join("docs")) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with(&prefix) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Applies what `settle_plan` decided, and removes the temporary compacted logs, which are never the log.
pub(crate) fn settle_apply(
    root: &Path,
    catalog: &Catalog,
    name: &str,
    settled: Option<u64>,
) -> Result<(), CharmsError> {
    remove_compaction_temps(root, name);
    if let Some(len) = settled {
        catalog.update(name, |e| {
            e.durable_log_len = len;
            e.compaction_pending = None;
        })?;
    }
    Ok(())
}

/// A collection that passed the open checks, with what its open still has to do.
struct Planned {
    name: String,
    schema: Vec<(String, crate::value::FieldKind)>,
    /// The interrupted compaction's settled log length, if one was pending. See `settle_plan`.
    settled: Option<u64>,
    /// Replayed, not yet truncated. Ignored when `docs_missing`.
    docs: DocStore,
    /// The log file is absent and nothing was synced to it, so it is created on open.
    docs_missing: bool,
    store: VectorStore,
    index_path: PathBuf,
    keep_vectors: bool,
    vector_storage: VectorStorage,
}

/// The collection's vector mode: `None` when vectors are not kept.
fn keep_mode(keep_vectors: bool, storage: VectorStorage) -> Option<VectorStorage> {
    keep_vectors.then_some(storage)
}

/// Checks one collection without writing anything. Refusals are returned here, before any file changes.
///
/// A log that is missing while the catalog says it held synced bytes is refused, not recreated:
/// recreating it would hide the loss.
/// Plans every collection, in catalog order. Writes nothing.
fn plan_all(root: &Path, catalog: &Catalog) -> Result<Vec<Planned>, CharmsError> {
    catalog
        .names()?
        .iter()
        .map(|name| plan_collection(root, catalog, name))
        .collect()
}

fn plan_collection(root: &Path, catalog: &Catalog, name: &str) -> Result<Planned, CharmsError> {
    let entry = catalog
        .get(name)?
        .ok_or_else(|| CharmsError::RecoveryError(format!("{name} vanished")))?;
    let settled = settle_plan(root, name, &entry)?;
    let durable_log_len = settled.unwrap_or(entry.durable_log_len);
    let schema = entry.schema()?;
    let path = resolved(docs_path(root, name), legacy_docs_path(root, name));
    let docs_missing = !path.exists();
    let docs = if docs_missing {
        if durable_log_len > 0 {
            return Err(CharmsError::RecoveryError(format!(
                "collection {name:?}: the document log is missing; it held {durable_log_len} bytes at its \
                 last sync. A file was removed outside Charms"
            )));
        }
        DocStore::absent(&path, schema.clone())
    } else {
        DocStore::open_unchecked(&path, schema.clone(), durable_log_len)?
    };
    let index_path = resolved(index_path(root, name), legacy_index_path(root, name));
    let store = if index_path.exists() {
        VectorStore::load(&index_path, entry.dimension)?
    } else {
        match entry.dimension {
            Some(dim) => VectorStore::new(dim, entry.bit_width)?,
            None => VectorStore::new_lazy(entry.bit_width)?,
        }
    };
    if docs.log_len() < durable_log_len || store.len() < entry.durable_vectors {
        return Err(CharmsError::RecoveryError(format!(
            "collection {name:?}: the document log or the vector index is shorter than at its \
             last sync (log {} of {} bytes, vectors {} of {}); a file was truncated or removed \
             outside Charms",
            docs.log_len(),
            durable_log_len,
            store.len(),
            entry.durable_vectors,
        )));
    }
    let ids: std::collections::HashSet<u64> = store.ids().collect();
    let mismatch = recovery::classify(
        &docs,
        &ids,
        store.len(),
        entry.durable_vectors,
        durable_log_len,
    );
    if let Some(refusal) = mismatch.refusal(name, &path, &index_path, durable_log_len) {
        return Err(CharmsError::RecoveryError(refusal));
    }
    Ok(Planned {
        keep_vectors: entry.keep_vectors,
        vector_storage: entry.vector_storage,
        name: name.to_string(),
        schema,
        settled,
        docs,
        docs_missing,
        store,
        index_path,
    })
}

/// Holds an exclusive advisory lock on `<root>/LOCK` for the life of the handle.
pub(crate) fn acquire_lock(root: &Path) -> Result<File, CharmsError> {
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(root.join("LOCK"))
        .map_err(io_err)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => {
            Err(CharmsError::DatabaseLocked(root.display().to_string()))
        }
        Err(TryLockError::Error(e)) => Err(io_err(e)),
    }
}

/// File extensions. Databases written by earlier builds used `.zvec` and `.zdocs`; those files are renamed to the
/// current extensions when the database is opened (see `migrate_legacy_files`).
const INDEX_EXT: &str = "cvec";
const DOCS_EXT: &str = "cdocs";
const LEGACY_INDEX_EXT: &str = "zvec";
const LEGACY_DOCS_EXT: &str = "zdocs";

pub(crate) fn index_path(root: &Path, name: &str) -> PathBuf {
    root.join("vectors").join(format!("{name}.{INDEX_EXT}"))
}

pub(crate) fn docs_path(root: &Path, name: &str) -> PathBuf {
    root.join("docs").join(format!("{name}.{DOCS_EXT}"))
}

fn legacy_index_path(root: &Path, name: &str) -> PathBuf {
    root.join("vectors")
        .join(format!("{name}.{LEGACY_INDEX_EXT}"))
}

fn legacy_docs_path(root: &Path, name: &str) -> PathBuf {
    root.join("docs").join(format!("{name}.{LEGACY_DOCS_EXT}"))
}

/// Renames a collection's files from the legacy extensions to the current ones. Each rename stays inside one
/// folder, so it is atomic, and the folder is synced after it. A collection with both names present is refused:
/// the open does not guess which file is current. All checks run before the first rename, so a refusal changes
/// nothing.
/// The file to read for a current name: the current file if it exists, else the legacy file if that exists. Neither
/// is renamed here; `apply_legacy_moves` does that once every collection has passed its checks.
fn resolved(current: PathBuf, legacy: PathBuf) -> PathBuf {
    if !current.exists() && legacy.exists() {
        legacy
    } else {
        current
    }
}

/// The renames that move legacy files to their current names, and the refusal when both exist. Renames nothing.
fn legacy_moves(root: &Path, names: &[String]) -> Result<Vec<(PathBuf, PathBuf)>, CharmsError> {
    let mut moves = Vec::new();
    for name in names {
        for (current, legacy) in [
            (docs_path(root, name), legacy_docs_path(root, name)),
            (index_path(root, name), legacy_index_path(root, name)),
        ] {
            match (current.exists(), legacy.exists()) {
                (false, true) => moves.push((legacy, current)),
                (true, true) => {
                    return Err(CharmsError::RecoveryError(format!(
                        "both {} and {} exist; remove the one that is not current before opening",
                        current.display(),
                        legacy.display()
                    )));
                }
                _ => {}
            }
        }
    }
    Ok(moves)
}

fn apply_legacy_moves(moves: &[(PathBuf, PathBuf)]) -> Result<(), CharmsError> {
    for (legacy, current) in moves {
        fs::rename(legacy, current).map_err(io_err)?;
        sync_parent(current)?;
    }
    Ok(())
}

pub(crate) fn absolute(path: &Path) -> Result<PathBuf, CharmsError> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        std::env::current_dir()
            .map(|d| d.join(path))
            .map_err(io_err)
    }
}

fn lock_poisoned() -> CharmsError {
    CharmsError::VectorStoreError("database lock poisoned".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("charms-db-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn name_validation() {
        assert!(validate_collection_name("documents").is_ok());
        assert!(validate_collection_name("faq_2").is_ok());
        assert!(validate_collection_name("../../etc/passwd").is_err());
        assert!(validate_collection_name("1abc").is_err());
        assert!(validate_collection_name("Docs").is_err());
        assert!(validate_collection_name("").is_err());
    }

    #[test]
    fn path_with_spaces_and_metacharacters_works() {
        let dir = temp_dir("paths");
        // Windows does not allow '?' in file names, so the URL-like characters are Unix-only.
        #[cfg(unix)]
        let odd = std::env::temp_dir().join(format!("charms ?#&{}", std::process::id()));
        #[cfg(not(unix))]
        let odd = std::env::temp_dir().join(format!("charms space {}", std::process::id()));
        let _ = fs::remove_dir_all(&odd);
        {
            let db = VectorDB::open(&dir).unwrap();
            db.create_collection("sp", Some(8), 4)
                .unwrap()
                .add(1, &[1.0; 8], "ok", vec![])
                .unwrap();
        }
        assert!(VectorDB::open(&dir).is_ok());
        assert!(VectorDB::open(&odd).is_ok());
        fs::remove_dir_all(&dir).ok();
        fs::remove_dir_all(&odd).ok();
    }

    #[test]
    fn second_open_is_locked() {
        let dir = temp_dir("lock");
        let first = VectorDB::open(&dir).unwrap();
        assert!(matches!(
            VectorDB::open(&dir),
            Err(CharmsError::DatabaseLocked(_))
        ));
        drop(first);
        assert!(VectorDB::open(&dir).is_ok());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn add_search_across_reopen() {
        let dir = temp_dir("reopen");
        {
            let db = VectorDB::open(&dir).unwrap();
            let c = db.create_collection("docs", Some(8), 4).unwrap();
            c.add(
                1,
                &[1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                "hello",
                vec![],
            )
            .unwrap();
            db.flush().unwrap();
        }
        let db = VectorDB::open(&dir).unwrap();
        let c = db.get_collection("docs").unwrap();
        let hits = c
            .search(&[1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], 1, None)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].text, "hello");
        assert!(db.recovery_report().is_clean());
        drop(db);
        fs::remove_dir_all(&dir).ok();
    }

    /// Writes one collection with a document and returns the database folder, closed.
    fn one_closed_collection(tag: &str) -> PathBuf {
        let dir = temp_dir(tag);
        let db = VectorDB::open(&dir).unwrap();
        let c = db.create_collection("docs", Some(8), 4).unwrap();
        c.add(
            1,
            &[1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            "legacy",
            vec![],
        )
        .unwrap();
        db.flush().unwrap();
        drop(c);
        drop(db);
        dir
    }

    #[test]
    fn legacy_zdocs_and_zvec_files_are_renamed_on_open() {
        let dir = one_closed_collection("legacy-rename");
        let docs = dir.join("docs");
        let vectors = dir.join("vectors");
        fs::rename(docs.join("docs.cdocs"), docs.join("docs.zdocs")).unwrap();
        fs::rename(vectors.join("docs.cvec"), vectors.join("docs.zvec")).unwrap();

        let db = VectorDB::open(&dir).unwrap();
        let c = db.get_collection("docs").unwrap();
        let hits = c
            .search(&[1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], 1, None)
            .unwrap();
        assert_eq!(hits[0].text, "legacy");
        drop(c);
        drop(db);

        assert!(docs.join("docs.cdocs").exists());
        assert!(vectors.join("docs.cvec").exists());
        assert!(!docs.join("docs.zdocs").exists());
        assert!(!vectors.join("docs.zvec").exists());
        fs::remove_dir_all(&dir).ok();
    }

    /// A refused open must leave every file as it was (see `open_with`). A legacy file is renamed by the migration,
    /// which runs before the checks, so a refusal of the same collection must not leave it renamed.
    #[test]
    fn a_refused_open_does_not_rename_a_legacy_file() {
        let dir = one_closed_collection("refused-legacy");
        let docs = dir.join("docs");
        fs::rename(docs.join("docs.cdocs"), docs.join("docs.zdocs")).unwrap();
        // Shorten the legacy log below the length the catalog recorded: the open must refuse it.
        fs::OpenOptions::new()
            .write(true)
            .open(docs.join("docs.zdocs"))
            .unwrap()
            .set_len(0)
            .unwrap();

        assert!(VectorDB::open(&dir).is_err(), "open should be refused");
        assert!(
            docs.join("docs.zdocs").exists(),
            "the refused open renamed the legacy file"
        );
        assert!(
            !docs.join("docs.cdocs").exists(),
            "the refused open renamed the legacy file"
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_collection_with_both_names_is_refused_and_nothing_is_renamed() {
        let dir = one_closed_collection("both-names");
        let docs = dir.join("docs");
        fs::copy(docs.join("docs.cdocs"), docs.join("docs.zdocs")).unwrap();

        match VectorDB::open(&dir) {
            Err(CharmsError::RecoveryError(msg)) => assert!(msg.contains("both"), "{msg}"),
            Err(other) => panic!("expected RecoveryError, got {other:?}"),
            Ok(_) => panic!("open should be refused"),
        }
        assert!(docs.join("docs.cdocs").exists());
        assert!(docs.join("docs.zdocs").exists());
        fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod temp_cleanup_tests {
    use super::*;
    use std::fs;

    /// Opening removes the temporary logs of its collection, under the old fixed name and under the unique names,
    /// and nothing else. A neighbouring collection whose name starts with the same letters keeps its files.
    #[test]
    fn remove_compaction_temps_removes_the_fixed_and_unique_names_of_one_collection() {
        let root = std::env::temp_dir().join(format!("charms-temps-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let docs = root.join("docs");
        fs::create_dir_all(&docs).unwrap();
        let removed = [
            "cp.log.compact",
            "cp.log.compact.42-7",
            "cp.log.compact.42-8",
        ];
        let kept = [
            "cp.cdocs",
            "cp2.log.compact.1-1",
            "cpx.log.compact",
            "other.log.compact.9-9",
        ];
        for name in removed.iter().chain(kept.iter()) {
            fs::write(docs.join(name), b"x").unwrap();
        }

        remove_compaction_temps(&root, "cp");

        for name in removed {
            assert!(!docs.join(name).exists(), "{name} was not removed");
        }
        for name in kept {
            assert!(
                docs.join(name).exists(),
                "{name} was removed but belongs to another file"
            );
        }
        fs::remove_dir_all(&root).ok();
    }
}
