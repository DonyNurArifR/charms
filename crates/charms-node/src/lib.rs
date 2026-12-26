//! Node.js binding for Charms. This is the raw N-API surface. Structured values (metadata, filters, results) cross
//! the boundary as JSON, and `node/index.js` turns them into the typed API. The parsing lives in `charms-wire`.
//!
//! Errors are thrown with a message of the form `CODE|text`. `node/index.js` splits it into `error.code` and
//! `error.message`.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};

use charms_core as core;
use charms_wire as wire;
use charms_wire::{WireError, WireResult};
use napi::bindgen_prelude::Float32Array;
use napi::{Error, Status};
use napi_derive::napi;

type NapiResult<T> = napi::Result<T>;

/// Turns a wire error into the error thrown to JavaScript.
fn throw<T>(r: WireResult<T>) -> NapiResult<T> {
    r.map_err(|e| Error::new(Status::GenericFailure, e.to_string()))
}

/// Runs a core call. A panic becomes a `PANIC` error, as in the other bindings.
fn guarded<T>(f: impl FnOnce() -> Result<T, core::CharmsError>) -> NapiResult<T> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(e)) => throw(Err(WireError::from(e))),
        Err(payload) => {
            let message = payload
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown panic".into());
            throw(Err(WireError::panicked(message)))
        }
    }
}

fn lock_error() -> Error {
    Error::new(
        Status::GenericFailure,
        WireError::panicked("database lock poisoned").to_string(),
    )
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
            .map_err(|_| lock_error())?
            .clone()
            .ok_or_else(|| Error::new(Status::GenericFailure, WireError::closed().to_string()))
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
        throw(wire::repairs_json(&r))
    }

    #[napi]
    pub fn create_collection(
        &self,
        name: String,
        dimension: Option<u32>,
        bit_width: u32,
        keep_vectors: bool,
        vector_storage: Option<String>,
    ) -> NapiResult<Collection> {
        let db = self.db()?;
        let dim = dimension.map(|d| d as usize);
        let storage = match vector_storage.as_deref() {
            None => core::VectorStorage::Float32,
            Some(name) => match core::VectorStorage::parse(name) {
                Some(storage) => storage,
                None => {
                    return throw(Err(WireError::from(core::CharmsError::InvalidConfig(
                        format!(
                            "vectorStorage must be \"float32\" or \"quantized8\", got {name:?}"
                        ),
                    ))));
                }
            },
        };
        let c = guarded(|| {
            db.create_collection_with_storage(&name, dim, bit_width as usize, keep_vectors, storage)
        })?;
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
        throw(wire::repairs_json(&r))
    }

    #[napi]
    pub fn flush(&self) -> NapiResult<()> {
        let db = self.db()?;
        guarded(|| db.flush())
    }

    /// Closes the database. Closing twice is allowed.
    #[napi]
    pub fn close(&self) -> NapiResult<()> {
        let mut guard = self.inner.lock().map_err(|_| lock_error())?;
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
        let id = throw(wire::parse_id(id))?;
        let meta = throw(wire::parse_metadata(&metadata_json))?;
        let v = vector.to_vec();
        let inner = Arc::clone(&self.inner);
        guarded(|| inner.add(id, &v, &text, meta))
    }

    /// Adds many documents atomically. `recordsJson` is a JSON array of `{id, text, metadata}`, and `vectors`
    /// holds each record's vector in order. Returns how many were added.
    #[napi]
    pub fn add_many(&self, records_json: String, vectors: Float32Array) -> NapiResult<i64> {
        let flat = vectors.to_vec();
        let records = throw(wire::parse_records(&records_json, &flat))?;
        if records.is_empty() {
            return Ok(0);
        }
        let inner = Arc::clone(&self.inner);
        let n = guarded(|| inner.add_many(&records))?;
        Ok(n as i64)
    }

    /// One document as JSON, or `null` if it does not exist.
    #[napi]
    pub fn get(&self, id: i64) -> NapiResult<Option<String>> {
        let id = throw(wire::parse_id(id))?;
        let inner = Arc::clone(&self.inner);
        let row = guarded(|| inner.get(id))?;
        throw(wire::doc_json(row.as_ref()))
    }

    /// The documents that exist, as a JSON array. `idsJson` is a JSON array of ids.
    #[napi]
    pub fn get_many(&self, ids_json: String) -> NapiResult<String> {
        let ids = throw(wire::parse_ids_json(&ids_json))?;
        let inner = Arc::clone(&self.inner);
        let rows = guarded(|| inner.get_many(&ids))?;
        throw(wire::docs_json(&rows))
    }

    #[napi]
    pub fn delete(&self, id: i64) -> NapiResult<()> {
        let id = throw(wire::parse_id(id))?;
        let inner = Arc::clone(&self.inner);
        guarded(|| inner.delete(id))
    }

    /// Returns how many were deleted. `idsJson` is a JSON array of ids.
    #[napi]
    pub fn delete_many(&self, ids_json: String) -> NapiResult<i64> {
        let ids = throw(wire::parse_ids_json(&ids_json))?;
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
        throw(wire::stats_json(
            self.inner.name(),
            n,
            self.inner.dimension(),
            self.inner.bit_width(),
        ))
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
        let k = throw(wire::parse_top_k(top_k))?;
        let filter = match filter_json {
            Some(text) => Some(throw(wire::parse_filter(&text))?),
            None => None,
        };
        let v = vector.to_vec();
        let inner = Arc::clone(&self.inner);
        let hits = guarded(|| inner.search(&v, k, filter.as_ref()))?;
        throw(wire::hits_json(&hits))
    }
}
