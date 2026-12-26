//! Collection catalog: which collections exist, and their dimension, bit width and metadata
//! schema. Stored as one JSON file, replaced atomically on every change (write a temp file,
//! sync it, rename it over the old one, sync the directory).

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::docstore::{io_err, sync_parent};
use crate::error::CharmsError;
use crate::value::FieldKind;

/// One collection's configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    pub dimension: Option<usize>,
    pub bit_width: usize,
    /// (field name, kind name), in schema order.
    pub fields: Vec<(String, String)>,
    /// Log length in bytes, and vector count, at the last sync. A file found shorter than these
    /// was truncated or removed outside Charms, so opening refuses to continue. Entries written
    /// before this field existed read as 0, which disables the check for them.
    #[serde(default)]
    pub durable_log_len: u64,
    #[serde(default)]
    pub durable_vectors: usize,
    /// Set while a compaction has recorded its new log length (`durable_log_len`) but has not finished the
    /// rename and the swap. The value is the log length before the compaction. Opening uses it to tell
    /// an undone rename from a log changed outside Charms (docs/R3.md, section 5). Omitted when unset, so
    /// catalogs without it are written and read exactly as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_pending: Option<u64>,
    /// Whether each document keeps its original float vector, for exact reranking. Omitted when false,
    /// so catalogs for collections without it are written and read exactly as before.
    #[serde(default, skip_serializing_if = "is_false")]
    pub keep_vectors: bool,
    /// How kept vectors are stored. Omitted for float32, so catalogs without it are written and read as before.
    #[serde(default, skip_serializing_if = "is_float32")]
    pub vector_storage: crate::collection::VectorStorage,
}

fn is_float32(value: &crate::collection::VectorStorage) -> bool {
    *value == crate::collection::VectorStorage::Float32
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Entry {
    pub fn schema(&self) -> Result<Vec<(String, FieldKind)>, CharmsError> {
        self.fields
            .iter()
            .map(|(name, kind)| {
                FieldKind::parse(kind)
                    .map(|k| (name.clone(), k))
                    .ok_or_else(|| {
                        CharmsError::RecoveryError(format!(
                            "unknown field kind {kind:?} in catalog"
                        ))
                    })
            })
            .collect()
    }
}

#[derive(Serialize, Deserialize)]
struct CatalogFile {
    version: u32,
    collections: Vec<Entry>,
}

/// How a catalog write failed. `NotApplied`: the file still holds the old catalog. `MaybeApplied`: the file
/// was replaced, and the error came from the directory sync that follows.
enum Persist {
    NotApplied(CharmsError),
    MaybeApplied(CharmsError),
}

/// The catalog. Every method that changes it persists before returning.
pub struct Catalog {
    /// `None` for an in-memory database, whose catalog is never written.
    path: Option<PathBuf>,
    entries: Mutex<BTreeMap<String, Entry>>,
    /// Test hooks: the next write fails before or after its rename.
    #[cfg(test)]
    pub(crate) fail_persist_before_rename: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    pub(crate) fail_persist_after_rename: std::sync::atomic::AtomicBool,
}

/// On-disk format version of `catalog.json`. It also versions the record format in the logs: version 2
/// stores each document's field count as 32 bits. Bump it for any change that an older build cannot read.
pub const CATALOG_VERSION: u32 = 3;

impl Catalog {
    /// A catalog that lives only in memory. Nothing is written, and nothing is read on open.
    pub fn in_memory() -> Self {
        Self {
            path: None,
            entries: Mutex::new(BTreeMap::new()),
            #[cfg(test)]
            fail_persist_before_rename: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            fail_persist_after_rename: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub fn open(path: &Path) -> Result<Self, CharmsError> {
        let entries = if path.exists() {
            let text = fs::read_to_string(path).map_err(io_err)?;
            let file: CatalogFile = serde_json::from_str(&text)
                .map_err(|e| CharmsError::RecoveryError(format!("catalog is unreadable: {e}")))?;
            if file.version != CATALOG_VERSION {
                return Err(CharmsError::RecoveryError(format!(
                    "this database has catalog version {}, and this Charms reads version {CATALOG_VERSION}. \
                     Databases written by earlier releases cannot be read; create a new one",
                    file.version
                )));
            }
            file.collections
                .into_iter()
                .map(|e| (e.name.clone(), e))
                .collect()
        } else {
            BTreeMap::new()
        };
        Ok(Self {
            path: Some(path.to_path_buf()),
            entries: Mutex::new(entries),
            #[cfg(test)]
            fail_persist_before_rename: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            fail_persist_after_rename: std::sync::atomic::AtomicBool::new(false),
        })
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, BTreeMap<String, Entry>>, CharmsError> {
        self.entries
            .lock()
            .map_err(|_| CharmsError::PersistenceError("catalog lock poisoned".into()))
    }

    /// Removes a temporary catalog left by an interrupted write. It is never the catalog. Opening does this
    /// only after every collection has passed its checks, so a refused open removes nothing.
    pub fn clear_stale_temp(&self) {
        if let Some(path) = &self.path {
            let _ = fs::remove_file(path.with_extension("json.tmp"));
        }
    }

    pub fn get(&self, name: &str) -> Result<Option<Entry>, CharmsError> {
        Ok(self.lock()?.get(name).cloned())
    }

    pub fn names(&self) -> Result<Vec<String>, CharmsError> {
        Ok(self.lock()?.keys().cloned().collect())
    }

    pub fn insert(&self, entry: Entry) -> Result<(), CharmsError> {
        let mut map = self.lock()?;
        if map.contains_key(&entry.name) {
            return Err(CharmsError::CollectionAlreadyExists(entry.name));
        }
        let name = entry.name.clone();
        map.insert(name.clone(), entry);
        match self.persist(&map) {
            Ok(()) => Ok(()),
            Err(Persist::NotApplied(e)) => {
                map.remove(&name);
                Err(e)
            }
            Err(Persist::MaybeApplied(e)) => Err(e),
        }
    }

    /// Applies `change` to one entry and persists the result. If the change is not applied (the file
    /// still holds the old catalog), the in-memory entry reverts. If the file was replaced but its
    /// directory sync failed, the change may be applied: the in-memory entry keeps it, and the error
    /// says so (`CharmsError::PersistenceError`, see `persist`).
    pub fn update(&self, name: &str, change: impl FnOnce(&mut Entry)) -> Result<(), CharmsError> {
        let mut map = self.lock()?;
        let entry = map
            .get_mut(name)
            .ok_or_else(|| CharmsError::CollectionNotFound(name.to_string()))?;
        let before = entry.clone();
        change(entry);
        match self.persist(&map) {
            Ok(()) => Ok(()),
            Err(Persist::NotApplied(e)) => {
                map.insert(name.to_string(), before);
                Err(e)
            }
            Err(Persist::MaybeApplied(e)) => Err(e),
        }
    }

    pub fn remove(&self, name: &str) -> Result<(), CharmsError> {
        let mut map = self.lock()?;
        let Some(before) = map.remove(name) else {
            return Err(CharmsError::CollectionNotFound(name.to_string()));
        };
        match self.persist(&map) {
            Ok(()) => Ok(()),
            Err(Persist::NotApplied(e)) => {
                map.insert(name.to_string(), before);
                Err(e)
            }
            Err(Persist::MaybeApplied(e)) => Err(e),
        }
    }

    /// Writes the catalog atomically: temporary file, sync, rename, directory sync. A failure before
    /// the rename leaves the old catalog, and the temporary file is removed. A failure after it may
    /// leave the new catalog, and that is reported as `MaybeApplied`.
    fn persist(&self, map: &BTreeMap<String, Entry>) -> Result<(), Persist> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let file = CatalogFile {
            version: CATALOG_VERSION,
            collections: map.values().cloned().collect(),
        };
        let text = serde_json::to_string_pretty(&file)
            .map_err(|e| Persist::NotApplied(CharmsError::PersistenceError(e.to_string())))?;
        let tmp = path.with_extension("json.tmp");
        let before_rename = (|| -> Result<(), CharmsError> {
            let mut out = File::create(&tmp).map_err(io_err)?;
            out.write_all(text.as_bytes()).map_err(io_err)?;
            out.sync_all().map_err(io_err)?;
            #[cfg(test)]
            if self
                .fail_persist_before_rename
                .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                return Err(CharmsError::PersistenceError(
                    "injected catalog failure before rename".into(),
                ));
            }
            fs::rename(&tmp, path).map_err(io_err)
        })();
        if let Err(e) = before_rename {
            let _ = fs::remove_file(&tmp);
            return Err(Persist::NotApplied(e));
        }
        #[cfg(test)]
        if self
            .fail_persist_after_rename
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(Persist::MaybeApplied(CharmsError::PersistenceError(
                "injected catalog failure after rename".into(),
            )));
        }
        sync_parent(path).map_err(Persist::MaybeApplied)
    }
}

#[cfg(test)]
mod storage_tests {
    use super::Entry;
    use crate::collection::VectorStorage;

    fn entry_json(extra: &str) -> String {
        format!(
            r#"{{"name":"docs","dimension":8,"bit_width":4,"fields":[],"durable_log_len":0{extra}}}"#
        )
    }

    #[test]
    fn an_entry_without_the_field_reads_as_float32() {
        let e: Entry = serde_json::from_str(&entry_json(",\"keep_vectors\":true")).unwrap();
        assert!(e.keep_vectors);
        assert_eq!(e.vector_storage, VectorStorage::Float32);
    }

    #[test]
    fn float32_is_not_written_and_quantized_round_trips() {
        let mut e: Entry = serde_json::from_str(&entry_json("")).unwrap();
        let text = serde_json::to_string(&e).unwrap();
        assert!(
            !text.contains("vector_storage"),
            "float32 must stay out of old catalogs: {text}"
        );
        e.vector_storage = VectorStorage::Quantized8;
        let text = serde_json::to_string(&e).unwrap();
        assert!(text.contains("\"vector_storage\":\"quantized8\""), "{text}");
        let back: Entry = serde_json::from_str(&text).unwrap();
        assert_eq!(back.vector_storage, VectorStorage::Quantized8);
    }
}
