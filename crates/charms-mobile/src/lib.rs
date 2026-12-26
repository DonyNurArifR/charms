//! Charms for Android and iOS.
//!
//! The Rust core, exposed through UniFFI. UniFFI generates the Kotlin (Android) and Swift (iOS) bindings from
//! the types and methods below. Each method is a thin wrapper over the core. It runs under a panic guard and
//! returns the core's errors as `CharmsError`.
//!
//! Filters and metadata are typed: `MetaValue` and `Filter` mirror the core's types. The agent tools
//! (`describe`, `find_values`, `retrieve`, `tool_spec`, `fields_prompt`) take and return JSON text, since the core
//! defines their shape as JSON.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};

use charms_core as core;
use chrono::{DateTime, Utc};
use core::{MetadataSync, VectorDB as CoreDb};

uniffi::setup_scaffolding!();

/// The core's errors, one variant per core error kind, plus `DatabaseClosed` for calls after `close`.
#[derive(Debug, uniffi::Error)]
#[uniffi(flat_error)]
pub enum CharmsError {
    CollectionNotFound(String),
    CollectionClosed(String),
    CollectionAlreadyExists(String),
    InvalidCollectionName(String),
    DimensionMismatch { expected: u64, actual: u64 },
    InvalidDimension(u64),
    InvalidVector(String),
    DuplicateId(u64),
    VectorNotFound(u64),
    InvalidMetadata(String),
    InvalidFilter(String),
    InvalidArgument(String),
    InvalidConfig(String),
    DatabaseLocked(String),
    VectorStoreError(String),
    MetadataStoreError(String),
    PersistenceError(String),
    RecoveryError(String),
    Panic(String),
    DatabaseClosed,
}

impl std::fmt::Display for CharmsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CharmsError::DimensionMismatch { expected, actual } => {
                write!(f, "dimension mismatch: expected {expected}, got {actual}")
            }
            CharmsError::DuplicateId(id) => write!(f, "duplicate id: {id}"),
            CharmsError::VectorNotFound(id) => write!(f, "vector not found: {id}"),
            CharmsError::InvalidDimension(d) => write!(f, "invalid dimension {d}"),
            CharmsError::DatabaseClosed => write!(f, "database is closed"),
            other => write!(f, "{}", other.message()),
        }
    }
}

impl std::error::Error for CharmsError {}

impl CharmsError {
    fn message(&self) -> String {
        match self {
            CharmsError::CollectionNotFound(s)
            | CharmsError::CollectionClosed(s)
            | CharmsError::CollectionAlreadyExists(s)
            | CharmsError::InvalidCollectionName(s)
            | CharmsError::InvalidVector(s)
            | CharmsError::InvalidMetadata(s)
            | CharmsError::InvalidFilter(s)
            | CharmsError::InvalidArgument(s)
            | CharmsError::InvalidConfig(s)
            | CharmsError::DatabaseLocked(s)
            | CharmsError::VectorStoreError(s)
            | CharmsError::MetadataStoreError(s)
            | CharmsError::PersistenceError(s)
            | CharmsError::RecoveryError(s)
            | CharmsError::Panic(s) => s.clone(),
            _ => String::new(),
        }
    }
}

impl From<core::CharmsError> for CharmsError {
    fn from(e: core::CharmsError) -> Self {
        use core::CharmsError as E;
        match e {
            E::CollectionNotFound(s) => CharmsError::CollectionNotFound(s),
            E::CollectionClosed(s) => CharmsError::CollectionClosed(s),
            E::CollectionAlreadyExists(s) => CharmsError::CollectionAlreadyExists(s),
            E::InvalidCollectionName(s) => CharmsError::InvalidCollectionName(s),
            E::DimensionMismatch { expected, actual } => CharmsError::DimensionMismatch {
                expected: expected as u64,
                actual: actual as u64,
            },
            E::InvalidDimension(d) => CharmsError::InvalidDimension(d as u64),
            E::InvalidVector(s) => CharmsError::InvalidVector(s),
            E::DuplicateId(id) => CharmsError::DuplicateId(id),
            E::VectorNotFound(id) => CharmsError::VectorNotFound(id),
            E::InvalidMetadata(s) => CharmsError::InvalidMetadata(s),
            E::InvalidFilter(s) => CharmsError::InvalidFilter(s),
            E::InvalidArgument(s) => CharmsError::InvalidArgument(s),
            E::InvalidConfig(s) => CharmsError::InvalidConfig(s),
            E::DatabaseLocked(s) => CharmsError::DatabaseLocked(s),
            E::VectorStoreError(s) => CharmsError::VectorStoreError(s),
            E::MetadataStoreError(s) => CharmsError::MetadataStoreError(s),
            E::PersistenceError(s) => CharmsError::PersistenceError(s),
            E::RecoveryError(s) => CharmsError::RecoveryError(s),
            E::Panic(s) => CharmsError::Panic(s),
        }
    }
}

/// Runs a core call. A panic becomes `CharmsError::Panic`, as in the Python binding.
fn guarded<T>(f: impl FnOnce() -> Result<T, core::CharmsError>) -> Result<T, CharmsError> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(result) => result.map_err(CharmsError::from),
        Err(payload) => {
            let message = payload
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown panic".into());
            Err(CharmsError::Panic(message))
        }
    }
}

/// A typed metadata value. `Timestamp` is microseconds since the Unix epoch, in UTC.
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum MetaValue {
    Text { value: String },
    Integer { value: i64 },
    Float { value: f64 },
    Boolean { value: bool },
    Timestamp { micros: i64 },
}

/// One metadata field. Metadata is a list, so the order of the fields is kept.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MetaEntry {
    pub key: String,
    pub value: MetaValue,
}

/// A document to write with `Collection.add_many`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Record {
    pub id: u64,
    pub vector: Vec<f32>,
    pub text: String,
    pub metadata: Vec<MetaEntry>,
}

/// One search result.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Hit {
    pub id: u64,
    pub score: f32,
    pub text: String,
    pub metadata: Vec<MetaEntry>,
}

/// A stored document.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Document {
    pub id: u64,
    pub text: String,
    pub metadata: Vec<MetaEntry>,
}

/// A typed filter, for `Collection.search`. Combine filters with `And`, `Or` and `Not`.
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum Filter {
    Eq {
        field: String,
        value: MetaValue,
    },
    Ne {
        field: String,
        value: MetaValue,
    },
    Gt {
        field: String,
        value: MetaValue,
    },
    Gte {
        field: String,
        value: MetaValue,
    },
    Lt {
        field: String,
        value: MetaValue,
    },
    Lte {
        field: String,
        value: MetaValue,
    },
    In {
        field: String,
        values: Vec<MetaValue>,
    },
    Nin {
        field: String,
        values: Vec<MetaValue>,
    },
    And {
        filters: Vec<Filter>,
    },
    Or {
        filters: Vec<Filter>,
    },
    Not {
        filter: Box<Filter>,
    },
}

/// The result of `Collection.retrieve` for an agent.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Retrieval {
    pub hits: Vec<Hit>,
    pub applied: String,
    pub matched: u64,
    pub warnings: Vec<String>,
}

/// The repairs made when a database was opened, or by `rebuild`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct RecoveryReport {
    pub orphaned_rows_removed: u64,
    pub orphaned_vectors_removed: u64,
}

/// The result of `repairCollection`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RepairReport {
    pub collection: String,
    pub documents_removed: Vec<u64>,
    pub vectors_removed: Vec<u64>,
    /// The quarantine directory, or `None` when nothing was repaired and nothing was written.
    pub quarantine: Option<String>,
}

/// One collection's name, dimension, bit width and document count.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CollectionStats {
    pub name: String,
    pub count: u64,
    pub dimension: Option<u64>,
    pub bit_width: u64,
}

// ---------- conversions ----------

fn to_core_value(v: &MetaValue) -> Result<core::MetaValue, CharmsError> {
    Ok(match v {
        MetaValue::Text { value } => core::MetaValue::Text(value.clone()),
        MetaValue::Integer { value } => core::MetaValue::Integer(*value),
        MetaValue::Float { value } => {
            if !value.is_finite() {
                return Err(CharmsError::InvalidMetadata(
                    "float metadata must be finite (no NaN or infinity)".into(),
                ));
            }
            core::MetaValue::Float(*value)
        }
        MetaValue::Boolean { value } => core::MetaValue::Boolean(*value),
        MetaValue::Timestamp { micros } => {
            let dt = DateTime::<Utc>::from_timestamp_micros(*micros).ok_or_else(|| {
                CharmsError::InvalidMetadata(format!("timestamp {micros} is out of range"))
            })?;
            core::MetaValue::Timestamp(dt)
        }
    })
}

fn from_core_value(v: &core::MetaValue) -> MetaValue {
    match v {
        core::MetaValue::Text(s) => MetaValue::Text { value: s.clone() },
        core::MetaValue::Integer(i) => MetaValue::Integer { value: *i },
        core::MetaValue::Float(f) => MetaValue::Float { value: *f },
        core::MetaValue::Boolean(b) => MetaValue::Boolean { value: *b },
        core::MetaValue::Timestamp(dt) => MetaValue::Timestamp {
            micros: dt.timestamp_micros(),
        },
    }
}

fn to_core_metadata(entries: &[MetaEntry]) -> Result<Vec<(String, core::MetaValue)>, CharmsError> {
    entries
        .iter()
        .map(|e| Ok((e.key.clone(), to_core_value(&e.value)?)))
        .collect()
}

fn from_core_metadata(entries: &[(String, core::MetaValue)]) -> Vec<MetaEntry> {
    entries
        .iter()
        .map(|(k, v)| MetaEntry {
            key: k.clone(),
            value: from_core_value(v),
        })
        .collect()
}

fn to_core_values(values: &[MetaValue]) -> Result<Vec<core::MetaValue>, CharmsError> {
    values.iter().map(to_core_value).collect()
}

fn to_core_filter(f: &Filter) -> Result<core::Filter, CharmsError> {
    use core::Filter as F;
    Ok(match f {
        Filter::Eq { field, value } => F::Eq {
            field: field.clone(),
            value: to_core_value(value)?,
        },
        Filter::Ne { field, value } => F::Ne {
            field: field.clone(),
            value: to_core_value(value)?,
        },
        Filter::Gt { field, value } => F::Gt {
            field: field.clone(),
            value: to_core_value(value)?,
        },
        Filter::Gte { field, value } => F::Gte {
            field: field.clone(),
            value: to_core_value(value)?,
        },
        Filter::Lt { field, value } => F::Lt {
            field: field.clone(),
            value: to_core_value(value)?,
        },
        Filter::Lte { field, value } => F::Lte {
            field: field.clone(),
            value: to_core_value(value)?,
        },
        Filter::In { field, values } => F::In {
            field: field.clone(),
            values: to_core_values(values)?,
        },
        Filter::Nin { field, values } => F::Nin {
            field: field.clone(),
            values: to_core_values(values)?,
        },
        Filter::And { filters } => F::And(
            filters
                .iter()
                .map(to_core_filter)
                .collect::<Result<_, _>>()?,
        ),
        Filter::Or { filters } => F::Or(
            filters
                .iter()
                .map(to_core_filter)
                .collect::<Result<_, _>>()?,
        ),
        Filter::Not { filter } => F::Not(Box::new(to_core_filter(filter)?)),
    })
}

fn hit_from_core(h: core::Hit) -> Hit {
    Hit {
        id: h.id,
        score: h.score,
        text: h.text,
        metadata: from_core_metadata(&h.metadata),
    }
}

fn doc_from_core(row: core::DocumentRow) -> Document {
    Document {
        id: row.id,
        text: row.text,
        metadata: from_core_metadata(&row.metadata),
    }
}

fn parse_json(text: &str, what: &str) -> Result<serde_json::Value, CharmsError> {
    serde_json::from_str(text)
        .map_err(|e| CharmsError::InvalidArgument(format!("{what} is not valid JSON: {e}")))
}

fn parse_optional_json(
    text: Option<String>,
    what: &str,
) -> Result<Option<serde_json::Value>, CharmsError> {
    text.map(|t| parse_json(&t, what)).transpose()
}

fn recovery(r: core::RecoveryReport) -> RecoveryReport {
    RecoveryReport {
        orphaned_rows_removed: r.orphaned_rows_removed as u64,
        orphaned_vectors_removed: r.orphaned_vectors_removed as u64,
    }
}

// ---------- functions ----------

/// Opens (or creates) a database in `path`. `durable` syncs every write before it returns.
#[uniffi::export]
pub fn open_database(path: String, durable: bool) -> Result<Arc<Database>, CharmsError> {
    let sync = if durable {
        MetadataSync::Full
    } else {
        MetadataSync::Normal
    };
    let db = guarded(|| CoreDb::open_with(&path, sync))?;
    Ok(Arc::new(Database {
        inner: Mutex::new(Some(Arc::new(db))),
    }))
}

/// Repairs a collection that will not open, for a closed database. Writes a quarantine copy first.
#[uniffi::export]
pub fn repair_collection(path: String, name: String) -> Result<RepairReport, CharmsError> {
    let r = guarded(|| core::repair_collection(&path, &name))?;
    Ok(RepairReport {
        collection: r.collection,
        documents_removed: r.documents_removed,
        vectors_removed: r.vectors_removed,
        quarantine: r.quarantine.map(|p| p.display().to_string()),
    })
}

/// Reads a quarantine written by `repairCollection`, as JSON text.
#[uniffi::export]
pub fn read_quarantine(dir: String) -> Result<String, CharmsError> {
    let q = guarded(|| core::read_quarantine(&dir))?;
    let documents: Vec<serde_json::Value> = q
        .documents
        .iter()
        .map(|d| {
            let mut doc = serde_json::json!({ "id": d.id, "text": d.text, "metadata": d.metadata });
            if let Some(vector) = &d.vector {
                doc["vector"] = serde_json::json!(vector);
            }
            doc
        })
        .collect();
    Ok(serde_json::json!({
        "collection": q.collection,
        "documents": documents,
        "vectors": q.vectors,
        "index_snapshot": q.index_snapshot.map(|p| p.display().to_string()),
        "log_tail": q.log_tail.map(|p| p.display().to_string()),
    })
    .to_string())
}

// ---------- the database ----------

/// An open database. Call `closeDatabase`, or let it go out of scope, to release it. Collections taken from a database
/// stop working once it is closed.
#[derive(uniffi::Object)]
pub struct Database {
    inner: Mutex<Option<Arc<CoreDb>>>,
}

impl Database {
    fn db(&self) -> Result<Arc<CoreDb>, CharmsError> {
        self.inner
            .lock()
            .map_err(|_| CharmsError::Panic("database lock poisoned".into()))?
            .clone()
            .ok_or(CharmsError::DatabaseClosed)
    }
}

#[uniffi::export]
impl Database {
    /// The folder this database is in.
    pub fn path(&self) -> Result<String, CharmsError> {
        Ok(self.db()?.path().display().to_string())
    }

    /// The repairs made when this database was opened.
    pub fn recovery_report(&self) -> Result<RecoveryReport, CharmsError> {
        Ok(recovery(self.db()?.recovery_report()))
    }

    /// Creates a collection. `dimension` may be `None` to set it on the first add. `bitWidth` is 2, 3 or 4.
    pub fn create_collection(
        &self,
        name: String,
        dimension: Option<u64>,
        bit_width: u64,
    ) -> Result<Arc<Collection>, CharmsError> {
        self.create_collection_keeping_vectors(name, dimension, bit_width, false)
    }

    /// Like `create_collection`. With `keep_vectors`, searches rerank candidates by exact inner product, at
    /// about 8 times the memory of the quantized index.
    pub fn create_collection_keeping_vectors(
        &self,
        name: String,
        dimension: Option<u64>,
        bit_width: u64,
        keep_vectors: bool,
    ) -> Result<Arc<Collection>, CharmsError> {
        self.create_collection_with_storage(name, dimension, bit_width, keep_vectors, None)
    }

    /// Like `create_collection_keeping_vectors`, and chooses how kept vectors are stored: `"float32"` (the default,
    /// exact reranking) or `"quantized8"` (8-bit codes, about a quarter of the size, needs `keep_vectors`).
    pub fn create_collection_with_storage(
        &self,
        name: String,
        dimension: Option<u64>,
        bit_width: u64,
        keep_vectors: bool,
        vector_storage: Option<String>,
    ) -> Result<Arc<Collection>, CharmsError> {
        let storage = match vector_storage.as_deref() {
            None => core::VectorStorage::Float32,
            Some(name) => core::VectorStorage::parse(name).ok_or_else(|| {
                CharmsError::InvalidConfig(format!(
                    "vector_storage must be \"float32\" or \"quantized8\", got {name:?}"
                ))
            })?,
        };
        let db = self.db()?;
        let dim = dimension.map(|d| d as usize);
        let bits = bit_width as usize;
        let c =
            guarded(|| db.create_collection_with_storage(&name, dim, bits, keep_vectors, storage))?;
        Ok(Arc::new(Collection { inner: c }))
    }

    /// Returns an existing collection.
    pub fn get_collection(&self, name: String) -> Result<Arc<Collection>, CharmsError> {
        let db = self.db()?;
        let c = guarded(|| db.get_collection(&name))?;
        Ok(Arc::new(Collection { inner: c }))
    }

    pub fn list_collections(&self) -> Result<Vec<String>, CharmsError> {
        let db = self.db()?;
        guarded(|| db.list_collections())
    }

    pub fn drop_collection(&self, name: String) -> Result<(), CharmsError> {
        let db = self.db()?;
        guarded(|| db.drop_collection(&name))
    }

    /// Reconciles a collection's index and documents, and reports what was repaired.
    pub fn rebuild(&self, name: String) -> Result<RecoveryReport, CharmsError> {
        let db = self.db()?;
        let r = guarded(|| db.get_collection(&name)?.reconcile())?;
        Ok(recovery(r))
    }

    /// Writes the pending changes to disk.
    pub fn flush(&self) -> Result<(), CharmsError> {
        let db = self.db()?;
        guarded(|| db.flush())
    }

    /// Closes the database. Later calls return `DatabaseClosed`. Closing twice is allowed. Named so that it
    /// does not clash with `AutoCloseable.close()` in Kotlin.
    pub fn close_database(&self) -> Result<(), CharmsError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| CharmsError::Panic("database lock poisoned".into()))?;
        guard.take();
        Ok(())
    }
}

// ---------- the collection ----------

/// One collection of vectors and their documents.
#[derive(uniffi::Object)]
pub struct Collection {
    inner: Arc<core::Collection>,
}

#[uniffi::export]
impl Collection {
    pub fn name(&self) -> String {
        self.inner.name().to_string()
    }

    /// The vector dimension, or `None` if it is not set yet.
    pub fn dimension(&self) -> Option<u64> {
        self.inner.dimension().map(|d| d as u64)
    }

    pub fn bit_width(&self) -> u64 {
        self.inner.bit_width() as u64
    }

    /// Adds one document.
    pub fn add(
        &self,
        id: u64,
        vector: Vec<f32>,
        text: String,
        metadata: Vec<MetaEntry>,
    ) -> Result<(), CharmsError> {
        let meta = to_core_metadata(&metadata)?;
        let inner = Arc::clone(&self.inner);
        guarded(|| inner.add(id, &vector, &text, meta))
    }

    /// Adds many documents atomically: all of them, or none. Returns how many were added.
    pub fn add_many(&self, records: Vec<Record>) -> Result<u64, CharmsError> {
        let core_records = records
            .iter()
            .map(|r| {
                Ok(core::collection::Record {
                    id: r.id,
                    vector: r.vector.clone(),
                    text: r.text.clone(),
                    metadata: to_core_metadata(&r.metadata)?,
                })
            })
            .collect::<Result<Vec<_>, CharmsError>>()?;
        let inner = Arc::clone(&self.inner);
        let n = guarded(|| inner.add_many(&core_records))?;
        Ok(n as u64)
    }

    /// Returns one document, or `None` if it does not exist.
    pub fn get(&self, id: u64) -> Result<Option<Document>, CharmsError> {
        let inner = Arc::clone(&self.inner);
        let row = guarded(|| inner.get(id))?;
        Ok(row.map(doc_from_core))
    }

    pub fn get_many(&self, ids: Vec<u64>) -> Result<Vec<Document>, CharmsError> {
        let inner = Arc::clone(&self.inner);
        let rows = guarded(|| inner.get_many(&ids))?;
        Ok(rows.into_iter().map(doc_from_core).collect())
    }

    /// Deletes one document.
    pub fn delete(&self, id: u64) -> Result<(), CharmsError> {
        let inner = Arc::clone(&self.inner);
        guarded(|| inner.delete(id))
    }

    /// Deletes many documents. Returns how many were deleted.
    pub fn delete_many(&self, ids: Vec<u64>) -> Result<u64, CharmsError> {
        let inner = Arc::clone(&self.inner);
        let n = guarded(|| inner.delete_many(&ids))?;
        Ok(n as u64)
    }

    pub fn count(&self) -> Result<u64, CharmsError> {
        let inner = Arc::clone(&self.inner);
        let n = guarded(|| inner.count())?;
        Ok(n as u64)
    }

    /// The name, document count, dimension and bit width.
    pub fn stats(&self) -> Result<CollectionStats, CharmsError> {
        Ok(CollectionStats {
            name: self.inner.name().to_string(),
            count: self.count()?,
            dimension: self.inner.dimension().map(|d| d as u64),
            bit_width: self.inner.bit_width() as u64,
        })
    }

    /// Sets the quantizer from a sample of vectors. Call it before the first add when the first vectors are
    /// not representative.
    pub fn calibrate(&self, sample: Vec<f32>) -> Result<(), CharmsError> {
        let inner = Arc::clone(&self.inner);
        guarded(|| inner.calibrate(&sample))
    }

    /// The nearest documents to `vector`. `filter` narrows them. `topK` must be above zero.
    pub fn search(
        &self,
        vector: Vec<f32>,
        top_k: u64,
        filter: Option<Filter>,
    ) -> Result<Vec<Hit>, CharmsError> {
        let core_filter = filter.as_ref().map(to_core_filter).transpose()?;
        let inner = Arc::clone(&self.inner);
        let hits = guarded(|| inner.search(&vector, top_k as usize, core_filter.as_ref()))?;
        Ok(hits.into_iter().map(hit_from_core).collect())
    }

    /// The fields and their values within the caller's scope, as JSON. `scopeJson` is the fixed filter, for
    /// example the tenant, or `None`.
    pub fn describe(&self, scope_json: Option<String>) -> Result<String, CharmsError> {
        let scope = parse_optional_json(scope_json, "scope")?;
        let inner = Arc::clone(&self.inner);
        let v = guarded(|| inner.describe(scope.as_ref()))?;
        Ok(v.to_string())
    }

    /// The values of one field that contain `text`, most frequent first, as JSON.
    pub fn find_values(
        &self,
        field: String,
        text: String,
        limit: u64,
        scope_json: Option<String>,
    ) -> Result<String, CharmsError> {
        let scope = parse_optional_json(scope_json, "scope")?;
        let inner = Arc::clone(&self.inner);
        let v = guarded(|| inner.find_values(&field, &text, limit as usize, scope.as_ref()))?;
        Ok(serde_json::Value::Array(v).to_string())
    }

    /// Retrieval for an agent. `whereJson` is the model's filter, and `scopeJson` is the caller's fixed filter.
    /// The two are ANDed, so the model cannot widen the scope.
    pub fn retrieve(
        &self,
        vector: Vec<f32>,
        top_k: u64,
        where_json: Option<String>,
        scope_json: Option<String>,
    ) -> Result<Retrieval, CharmsError> {
        let where_ = parse_optional_json(where_json, "where")?;
        let scope = parse_optional_json(scope_json, "scope")?;
        let inner = Arc::clone(&self.inner);
        let r =
            guarded(|| inner.retrieve(&vector, top_k as usize, where_.as_ref(), scope.as_ref()))?;
        Ok(Retrieval {
            hits: r.hits.into_iter().map(hit_from_core).collect(),
            applied: r.applied,
            matched: r.matched as u64,
            warnings: r.warnings,
        })
    }

    /// The fields and their values as plain text for a prompt, within the scope.
    pub fn fields_prompt(&self, scope_json: Option<String>) -> Result<String, CharmsError> {
        let scope = parse_optional_json(scope_json, "scope")?;
        let inner = Arc::clone(&self.inner);
        guarded(|| inner.fields_prompt(scope.as_ref()))
    }

    /// The tool definition for a model, as JSON.
    pub fn tool_spec(
        &self,
        tool_name: String,
        scope_json: Option<String>,
    ) -> Result<String, CharmsError> {
        let scope = parse_optional_json(scope_json, "scope")?;
        let inner = Arc::clone(&self.inner);
        let v = guarded(|| inner.tool_spec(&tool_name, scope.as_ref()))?;
        Ok(v.to_string())
    }
}

#[cfg(test)]
mod tests;
