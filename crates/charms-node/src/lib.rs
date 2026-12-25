//! Node.js binding for Charms. This is the raw N-API surface. Structured values (metadata, filters, results) cross
//! the boundary as JSON, and `node/index.js` turns them into the typed API.
//!
//! Errors are thrown with a message of the form `CODE|text`. `node/index.js` splits it into `error.code` and
//! `error.message`.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};

use charms_core as core;
use chrono::{DateTime, Utc};
use napi::bindgen_prelude::Float32Array;
use napi::{Error, Status};
use napi_derive::napi;
use serde::Deserialize;
use serde_json::{Value, json};

type NapiResult<T> = napi::Result<T>;

/// The error code for a core error. Mirrors the variant names of the other bindings.
fn code(e: &core::CharmsError) -> &'static str {
    use core::CharmsError as E;
    match e {
        E::CollectionNotFound(_) => "COLLECTION_NOT_FOUND",
        E::CollectionClosed(_) => "COLLECTION_CLOSED",
        E::CollectionAlreadyExists(_) => "COLLECTION_ALREADY_EXISTS",
        E::InvalidCollectionName(_) => "INVALID_COLLECTION_NAME",
        E::DimensionMismatch { .. } => "DIMENSION_MISMATCH",
        E::InvalidDimension(_) => "INVALID_DIMENSION",
        E::InvalidVector(_) => "INVALID_VECTOR",
        E::DuplicateId(_) => "DUPLICATE_ID",
        E::VectorNotFound(_) => "VECTOR_NOT_FOUND",
        E::InvalidMetadata(_) => "INVALID_METADATA",
        E::InvalidFilter(_) => "INVALID_FILTER",
        E::InvalidArgument(_) => "INVALID_ARGUMENT",
        E::InvalidConfig(_) => "INVALID_CONFIG",
        E::DatabaseLocked(_) => "DATABASE_LOCKED",
        E::VectorStoreError(_) => "VECTOR_STORE_ERROR",
        E::MetadataStoreError(_) => "METADATA_STORE_ERROR",
        E::PersistenceError(_) => "PERSISTENCE_ERROR",
        E::RecoveryError(_) => "RECOVERY_ERROR",
        E::Panic(_) => "PANIC",
    }
}

fn js_error(e: core::CharmsError) -> Error {
    Error::new(Status::GenericFailure, format!("{}|{}", code(&e), e))
}

fn closed() -> Error {
    Error::new(
        Status::GenericFailure,
        "DATABASE_CLOSED|the database is closed".to_string(),
    )
}

fn arg(message: String) -> Error {
    Error::new(
        Status::GenericFailure,
        format!("INVALID_ARGUMENT|{message}"),
    )
}

/// Runs a core call. A panic becomes a `PANIC` error, as in the other bindings.
fn guarded<T>(f: impl FnOnce() -> Result<T, core::CharmsError>) -> NapiResult<T> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(result) => result.map_err(js_error),
        Err(payload) => {
            let message = payload
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown panic".into());
            Err(Error::new(
                Status::GenericFailure,
                format!("PANIC|{message}"),
            ))
        }
    }
}

// ---------- values in and out ----------

/// A metadata value as sent from JavaScript: `{"type": "...", ...}`.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum WireValue {
    Text {
        value: String,
    },
    /// A decimal string, so the full 64-bit range survives JavaScript.
    Integer {
        value: String,
    },
    Float {
        value: f64,
    },
    Boolean {
        value: bool,
    },
    /// Microseconds since the Unix epoch, as a decimal string.
    Timestamp {
        micros: String,
    },
}

#[derive(Deserialize)]
struct WireEntry {
    key: String,
    value: WireValue,
}

#[derive(Deserialize)]
struct WireRecord {
    id: i64,
    text: String,
    metadata: Vec<WireEntry>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
enum WireFilter {
    Eq {
        field: String,
        value: WireValue,
    },
    Ne {
        field: String,
        value: WireValue,
    },
    Gt {
        field: String,
        value: WireValue,
    },
    Gte {
        field: String,
        value: WireValue,
    },
    Lt {
        field: String,
        value: WireValue,
    },
    Lte {
        field: String,
        value: WireValue,
    },
    In {
        field: String,
        values: Vec<WireValue>,
    },
    Nin {
        field: String,
        values: Vec<WireValue>,
    },
    And {
        filters: Vec<WireFilter>,
    },
    Or {
        filters: Vec<WireFilter>,
    },
    Not {
        filter: Box<WireFilter>,
    },
}

fn to_core_value(v: &WireValue) -> NapiResult<core::MetaValue> {
    Ok(match v {
        WireValue::Text { value } => core::MetaValue::Text(value.clone()),
        WireValue::Integer { value } => core::MetaValue::Integer(
            value
                .parse::<i64>()
                .map_err(|_| arg(format!("integer {value} is out of 64-bit range")))?,
        ),
        WireValue::Float { value } => {
            if !value.is_finite() {
                return Err(Error::new(
                    Status::GenericFailure,
                    "INVALID_METADATA|float metadata must be finite (no NaN or infinity)"
                        .to_string(),
                ));
            }
            core::MetaValue::Float(*value)
        }
        WireValue::Boolean { value } => core::MetaValue::Boolean(*value),
        WireValue::Timestamp { micros } => {
            let n: i64 = micros.parse().map_err(|_| {
                arg(format!(
                    "timestamp {micros} is not a number of microseconds"
                ))
            })?;
            let dt = DateTime::<Utc>::from_timestamp_micros(n)
                .ok_or_else(|| arg(format!("timestamp {micros} is out of range")))?;
            core::MetaValue::Timestamp(dt)
        }
    })
}

fn to_core_metadata(entries: &[WireEntry]) -> NapiResult<Vec<(String, core::MetaValue)>> {
    entries
        .iter()
        .map(|e| Ok((e.key.clone(), to_core_value(&e.value)?)))
        .collect()
}

fn value_out(v: &core::MetaValue) -> Value {
    match v {
        core::MetaValue::Text(s) => json!({ "type": "text", "value": s }),
        // Integers and timestamps go out as strings, so JavaScript keeps the full 64-bit value.
        core::MetaValue::Integer(i) => json!({ "type": "integer", "value": i.to_string() }),
        core::MetaValue::Float(f) => json!({ "type": "float", "value": f }),
        core::MetaValue::Boolean(b) => json!({ "type": "boolean", "value": b }),
        core::MetaValue::Timestamp(dt) => {
            json!({ "type": "timestamp", "micros": dt.timestamp_micros().to_string() })
        }
    }
}

fn metadata_out(entries: &[(String, core::MetaValue)]) -> Value {
    Value::Array(
        entries
            .iter()
            .map(|(k, v)| json!({ "key": k, "value": value_out(v) }))
            .collect(),
    )
}

fn to_core_filter(f: &WireFilter) -> NapiResult<core::Filter> {
    use core::Filter as F;
    Ok(match f {
        WireFilter::Eq { field, value } => F::Eq {
            field: field.clone(),
            value: to_core_value(value)?,
        },
        WireFilter::Ne { field, value } => F::Ne {
            field: field.clone(),
            value: to_core_value(value)?,
        },
        WireFilter::Gt { field, value } => F::Gt {
            field: field.clone(),
            value: to_core_value(value)?,
        },
        WireFilter::Gte { field, value } => F::Gte {
            field: field.clone(),
            value: to_core_value(value)?,
        },
        WireFilter::Lt { field, value } => F::Lt {
            field: field.clone(),
            value: to_core_value(value)?,
        },
        WireFilter::Lte { field, value } => F::Lte {
            field: field.clone(),
            value: to_core_value(value)?,
        },
        WireFilter::In { field, values } => F::In {
            field: field.clone(),
            values: values
                .iter()
                .map(to_core_value)
                .collect::<NapiResult<_>>()?,
        },
        WireFilter::Nin { field, values } => F::Nin {
            field: field.clone(),
            values: values
                .iter()
                .map(to_core_value)
                .collect::<NapiResult<_>>()?,
        },
        WireFilter::And { filters } => F::And(
            filters
                .iter()
                .map(to_core_filter)
                .collect::<NapiResult<_>>()?,
        ),
        WireFilter::Or { filters } => F::Or(
            filters
                .iter()
                .map(to_core_filter)
                .collect::<NapiResult<_>>()?,
        ),
        WireFilter::Not { filter } => F::Not(Box::new(to_core_filter(filter)?)),
    })
}

fn id_of(id: i64) -> NapiResult<u64> {
    u64::try_from(id).map_err(|_| arg(format!("id {id} must not be negative")))
}

fn ids_of(ids: &[i64]) -> NapiResult<Vec<u64>> {
    ids.iter().map(|&i| id_of(i)).collect()
}

fn to_json(v: Value) -> NapiResult<String> {
    serde_json::to_string(&v).map_err(|e| arg(format!("could not encode the result: {e}")))
}

fn doc_out(row: &core::DocumentRow) -> Value {
    json!({ "id": row.id, "text": row.text, "metadata": metadata_out(&row.metadata) })
}

// ---------- the database ----------

/// Opens or creates the database in `path`. `durable` syncs every write before it returns.
#[napi]
pub fn open_database(path: String, durable: bool) -> NapiResult<Database> {
    let sync = if durable {
        core::MetadataSync::Full
    } else {
        core::MetadataSync::Normal
    };
    let db = guarded(|| core::VectorDB::open_with(&path, sync))?;
    Ok(Database {
        inner: Mutex::new(Some(Arc::new(db))),
    })
}

/// An open database. Call `close` when done; later calls throw `DATABASE_CLOSED`.
#[napi]
pub struct Database {
    inner: Mutex<Option<Arc<core::VectorDB>>>,
}

impl Database {
    fn db(&self) -> NapiResult<Arc<core::VectorDB>> {
        self.inner
            .lock()
            .map_err(|_| {
                Error::new(
                    Status::GenericFailure,
                    "PANIC|database lock poisoned".to_string(),
                )
            })?
            .clone()
            .ok_or_else(closed)
    }
}

#[napi]
impl Database {
    #[napi(getter)]
    pub fn path(&self) -> NapiResult<String> {
        Ok(self.db()?.path().display().to_string())
    }

    /// The repairs made when this database was opened, as JSON.
    #[napi]
    pub fn recovery_report(&self) -> NapiResult<String> {
        let r = self.db()?.recovery_report();
        to_json(json!({
            "orphanedRowsRemoved": r.orphaned_rows_removed,
            "orphanedVectorsRemoved": r.orphaned_vectors_removed,
        }))
    }

    #[napi]
    pub fn create_collection(
        &self,
        name: String,
        dimension: Option<u32>,
        bit_width: u32,
        keep_vectors: bool,
    ) -> NapiResult<Collection> {
        let db = self.db()?;
        let dim = dimension.map(|d| d as usize);
        let c =
            guarded(|| db.create_collection_with(&name, dim, bit_width as usize, keep_vectors))?;
        Ok(Collection { inner: c })
    }

    #[napi]
    pub fn get_collection(&self, name: String) -> NapiResult<Collection> {
        let db = self.db()?;
        let c = guarded(|| db.get_collection(&name))?;
        Ok(Collection { inner: c })
    }

    #[napi]
    pub fn list_collections(&self) -> NapiResult<Vec<String>> {
        let db = self.db()?;
        guarded(|| db.list_collections())
    }

    #[napi]
    pub fn drop_collection(&self, name: String) -> NapiResult<()> {
        let db = self.db()?;
        guarded(|| db.drop_collection(&name))
    }

    /// Re-runs crash reconciliation for one collection. Returns the repair counts as JSON.
    #[napi]
    pub fn rebuild(&self, name: String) -> NapiResult<String> {
        let db = self.db()?;
        let r = guarded(|| db.get_collection(&name)?.reconcile())?;
        to_json(json!({
            "orphanedRowsRemoved": r.orphaned_rows_removed,
            "orphanedVectorsRemoved": r.orphaned_vectors_removed,
        }))
    }

    #[napi]
    pub fn flush(&self) -> NapiResult<()> {
        let db = self.db()?;
        guarded(|| db.flush())
    }

    /// Closes the database. Closing twice is allowed.
    #[napi]
    pub fn close(&self) -> NapiResult<()> {
        let mut guard = self.inner.lock().map_err(|_| {
            Error::new(
                Status::GenericFailure,
                "PANIC|database lock poisoned".to_string(),
            )
        })?;
        guard.take();
        Ok(())
    }
}

// ---------- a collection ----------

/// One collection. Its methods take and return JSON. `node/index.js` gives the typed API.
#[napi]
pub struct Collection {
    inner: Arc<core::Collection>,
}

#[napi]
impl Collection {
    #[napi(getter)]
    pub fn name(&self) -> String {
        self.inner.name().to_string()
    }

    #[napi(getter)]
    pub fn dimension(&self) -> Option<u32> {
        self.inner.dimension().map(|d| d as u32)
    }

    #[napi(getter)]
    pub fn bit_width(&self) -> u32 {
        self.inner.bit_width() as u32
    }

    /// Adds one document. `metadataJson` is a JSON array of `{key, value}` entries.
    #[napi]
    pub fn add(
        &self,
        id: i64,
        vector: Float32Array,
        text: String,
        metadata_json: String,
    ) -> NapiResult<()> {
        let id = id_of(id)?;
        let entries: Vec<WireEntry> = serde_json::from_str(&metadata_json)
            .map_err(|e| arg(format!("metadata is not valid: {e}")))?;
        let meta = to_core_metadata(&entries)?;
        let v = vector.to_vec();
        let inner = Arc::clone(&self.inner);
        guarded(|| inner.add(id, &v, &text, meta))
    }

    /// Adds many documents atomically. `recordsJson` is a JSON array of `{id, text, metadata}`, and `vectors`
    /// holds each record's vector in order. Returns how many were added.
    #[napi]
    pub fn add_many(&self, records_json: String, vectors: Float32Array) -> NapiResult<i64> {
        let records: Vec<WireRecord> = serde_json::from_str(&records_json)
            .map_err(|e| arg(format!("records are not valid: {e}")))?;
        let flat = vectors.to_vec();
        if records.is_empty() {
            return Ok(0);
        }
        if !flat.len().is_multiple_of(records.len()) {
            return Err(arg(format!(
                "{} vector values do not divide evenly among {} records",
                flat.len(),
                records.len()
            )));
        }
        let dim = flat.len() / records.len();
        let mut core_records = Vec::with_capacity(records.len());
        for (i, r) in records.iter().enumerate() {
            core_records.push(core::collection::Record {
                id: id_of(r.id)?,
                vector: flat[i * dim..(i + 1) * dim].to_vec(),
                text: r.text.clone(),
                metadata: to_core_metadata(&r.metadata)?,
            });
        }
        let inner = Arc::clone(&self.inner);
        let n = guarded(|| inner.add_many(&core_records))?;
        Ok(n as i64)
    }

    /// One document as JSON, or `null` if it does not exist.
    #[napi]
    pub fn get(&self, id: i64) -> NapiResult<Option<String>> {
        let id = id_of(id)?;
        let inner = Arc::clone(&self.inner);
        let row = guarded(|| inner.get(id))?;
        row.map(|r| to_json(doc_out(&r))).transpose()
    }

    /// The documents that exist, as a JSON array.
    #[napi]
    pub fn get_many(&self, ids: Vec<i64>) -> NapiResult<String> {
        let ids = ids_of(&ids)?;
        let inner = Arc::clone(&self.inner);
        let rows = guarded(|| inner.get_many(&ids))?;
        to_json(Value::Array(rows.iter().map(doc_out).collect()))
    }

    #[napi]
    pub fn delete(&self, id: i64) -> NapiResult<()> {
        let id = id_of(id)?;
        let inner = Arc::clone(&self.inner);
        guarded(|| inner.delete(id))
    }

    /// Returns how many were deleted.
    #[napi]
    pub fn delete_many(&self, ids: Vec<i64>) -> NapiResult<i64> {
        let ids = ids_of(&ids)?;
        let inner = Arc::clone(&self.inner);
        let n = guarded(|| inner.delete_many(&ids))?;
        Ok(n as i64)
    }

    #[napi]
    pub fn count(&self) -> NapiResult<i64> {
        let inner = Arc::clone(&self.inner);
        let n = guarded(|| inner.count())?;
        Ok(n as i64)
    }

    /// Name, count, dimension and bit width, as JSON.
    #[napi]
    pub fn stats(&self) -> NapiResult<String> {
        let inner = Arc::clone(&self.inner);
        let n = guarded(|| inner.count())?;
        to_json(json!({
            "name": self.inner.name(),
            "count": n,
            "dimension": self.inner.dimension(),
            "bitWidth": self.inner.bit_width(),
        }))
    }

    /// Sets the quantizer from a flat sample of `n * dimension` values.
    #[napi]
    pub fn calibrate(&self, sample: Float32Array) -> NapiResult<()> {
        let s = sample.to_vec();
        let inner = Arc::clone(&self.inner);
        guarded(|| inner.calibrate(&s))
    }

    /// The nearest documents as a JSON array of `{id, score, text, metadata}`. `filterJson` is an optional
    /// filter tree from `node/index.js`.
    #[napi]
    pub fn search(
        &self,
        vector: Float32Array,
        top_k: i64,
        filter_json: Option<String>,
    ) -> NapiResult<String> {
        if top_k <= 0 {
            return Err(arg("topK must be above zero".to_string()));
        }
        let filter: Option<core::Filter> = match filter_json {
            Some(text) => {
                let wire: WireFilter = serde_json::from_str(&text)
                    .map_err(|e| arg(format!("filter is not valid: {e}")))?;
                Some(to_core_filter(&wire)?)
            }
            None => None,
        };
        let v = vector.to_vec();
        let inner = Arc::clone(&self.inner);
        let hits = guarded(|| inner.search(&v, top_k as usize, filter.as_ref()))?;
        to_json(Value::Array(
            hits.iter()
                .map(|h| {
                    json!({
                        "id": h.id,
                        "score": h.score,
                        "text": h.text,
                        "metadata": metadata_out(&h.metadata),
                    })
                })
                .collect(),
        ))
    }
}
