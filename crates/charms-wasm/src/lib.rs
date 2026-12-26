//! WebAssembly binding for Charms: an in-memory database for browsers and other JavaScript runtimes without a file
//! system. It exposes the same surface as the Node.js binding (`crates/charms-node`), and `web/index.mjs` gives the
//! typed API. Structured values cross as JSON text, parsed by `charms-wire`.
//!
//! Errors are thrown as `CODE|text`. A WebAssembly panic aborts the module instead of unwinding, so a panic cannot be
//! turned into an error here; the core avoids panics on every path that a caller can reach.

use std::sync::{Arc, Mutex};

use charms_core as core;
use charms_wire as wire;
use charms_wire::WireError;
use wasm_bindgen::prelude::*;

/// Turns a wire error into the exception thrown to JavaScript.
fn throw(e: WireError) -> JsError {
    JsError::new(&e.to_string())
}

/// Runs a core call, converting its error.
fn core_result<T>(r: Result<T, core::CharmsError>) -> Result<T, JsError> {
    r.map_err(|e| throw(WireError::from(e)))
}

/// Opens a database that lives only in memory. Nothing is written anywhere, and the data is gone when the page or
/// worker that holds it ends.
#[wasm_bindgen(js_name = openMemory)]
pub fn open_memory() -> Database {
    Database {
        inner: Mutex::new(Some(Arc::new(core::VectorDB::in_memory()))),
    }
}

/// An open in-memory database. Call `close` when done; later calls throw `DATABASE_CLOSED`.
#[wasm_bindgen]
pub struct Database {
    inner: Mutex<Option<Arc<core::VectorDB>>>,
}

impl Database {
    fn db(&self) -> Result<Arc<core::VectorDB>, JsError> {
        self.inner
            .lock()
            .map_err(|_| throw(WireError::panicked("database lock poisoned")))?
            .clone()
            .ok_or_else(|| throw(WireError::closed()))
    }
}

#[wasm_bindgen]
impl Database {
    /// Always empty: an in-memory database has no path. Kept so the surface matches the Node.js binding.
    #[wasm_bindgen(getter)]
    pub fn path(&self) -> Result<String, JsError> {
        self.db()?;
        Ok(String::new())
    }

    /// The repairs made when this database was opened, as JSON. Always zero for an in-memory database.
    #[wasm_bindgen(js_name = recoveryReport)]
    pub fn recovery_report(&self) -> Result<String, JsError> {
        let r = self.db()?.recovery_report();
        wire::repairs_json(&r).map_err(throw)
    }

    #[wasm_bindgen(js_name = createCollection)]
    pub fn create_collection(
        &self,
        name: String,
        dimension: Option<u32>,
        bit_width: u32,
        keep_vectors: bool,
        vector_storage: Option<String>,
    ) -> Result<Collection, JsError> {
        let db = self.db()?;
        let storage = match vector_storage.as_deref() {
            None => core::VectorStorage::Float32,
            Some(name) => core::VectorStorage::parse(name).ok_or_else(|| {
                throw(WireError::from(core::CharmsError::InvalidConfig(format!(
                    "vectorStorage must be \"float32\" or \"quantized8\", got {name:?}"
                ))))
            })?,
        };
        let c = core_result(db.create_collection_with_storage(
            &name,
            dimension.map(|d| d as usize),
            bit_width as usize,
            keep_vectors,
            storage,
        ))?;
        Ok(Collection { inner: c })
    }

    #[wasm_bindgen(js_name = getCollection)]
    pub fn get_collection(&self, name: String) -> Result<Collection, JsError> {
        let c = core_result(self.db()?.get_collection(&name))?;
        Ok(Collection { inner: c })
    }

    #[wasm_bindgen(js_name = listCollections)]
    pub fn list_collections(&self) -> Result<Vec<String>, JsError> {
        core_result(self.db()?.list_collections())
    }

    #[wasm_bindgen(js_name = dropCollection)]
    pub fn drop_collection(&self, name: String) -> Result<(), JsError> {
        core_result(self.db()?.drop_collection(&name))
    }

    /// Re-runs crash reconciliation for one collection. Returns the repair counts as JSON.
    pub fn rebuild(&self, name: String) -> Result<String, JsError> {
        let db = self.db()?;
        let r = core_result(db.get_collection(&name).and_then(|c| c.reconcile()))?;
        wire::repairs_json(&r).map_err(throw)
    }

    pub fn flush(&self) -> Result<(), JsError> {
        core_result(self.db()?.flush())
    }

    /// Closes the database. Closing twice is allowed.
    pub fn close(&self) -> Result<(), JsError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| throw(WireError::panicked("database lock poisoned")))?;
        guard.take();
        Ok(())
    }
}

/// One collection. Its methods take and return JSON where a structure is involved.
#[wasm_bindgen]
pub struct Collection {
    inner: Arc<core::Collection>,
}

#[wasm_bindgen]
impl Collection {
    #[wasm_bindgen(getter)]
    pub fn name(&self) -> String {
        self.inner.name().to_string()
    }

    #[wasm_bindgen(getter)]
    pub fn dimension(&self) -> Option<u32> {
        self.inner.dimension().map(|d| d as u32)
    }

    #[wasm_bindgen(getter, js_name = bitWidth)]
    pub fn bit_width(&self) -> u32 {
        self.inner.bit_width() as u32
    }

    /// Adds one document. `metadataJson` is a JSON array of `{key, value}` entries.
    pub fn add(
        &self,
        id: f64,
        vector: &[f32],
        text: String,
        metadata_json: String,
    ) -> Result<(), JsError> {
        let id = whole_id(id)?;
        let meta = wire::parse_metadata(&metadata_json).map_err(throw)?;
        core_result(self.inner.add(id, vector, &text, meta))
    }

    /// Adds many documents atomically. `recordsJson` is a JSON array of `{id, text, metadata}`, and `vectors` holds
    /// each record's vector in order. Returns how many were added.
    #[wasm_bindgen(js_name = addMany)]
    pub fn add_many(&self, records_json: String, vectors: &[f32]) -> Result<f64, JsError> {
        let records = wire::parse_records(&records_json, vectors).map_err(throw)?;
        if records.is_empty() {
            return Ok(0.0);
        }
        Ok(core_result(self.inner.add_many(&records))? as f64)
    }

    /// One document as JSON, or `undefined` if it does not exist.
    pub fn get(&self, id: f64) -> Result<Option<String>, JsError> {
        let id = whole_id(id)?;
        let row = core_result(self.inner.get(id))?;
        wire::doc_json(row.as_ref()).map_err(throw)
    }

    /// The documents that exist, as a JSON array. `idsJson` is a JSON array of ids.
    #[wasm_bindgen(js_name = getMany)]
    pub fn get_many(&self, ids_json: String) -> Result<String, JsError> {
        let ids = wire::parse_ids_json(&ids_json).map_err(throw)?;
        let rows = core_result(self.inner.get_many(&ids))?;
        wire::docs_json(&rows).map_err(throw)
    }

    pub fn delete(&self, id: f64) -> Result<(), JsError> {
        let id = whole_id(id)?;
        core_result(self.inner.delete(id))
    }

    /// Returns how many were deleted. `idsJson` is a JSON array of ids.
    #[wasm_bindgen(js_name = deleteMany)]
    pub fn delete_many(&self, ids_json: String) -> Result<f64, JsError> {
        let ids = wire::parse_ids_json(&ids_json).map_err(throw)?;
        Ok(core_result(self.inner.delete_many(&ids))? as f64)
    }

    pub fn count(&self) -> Result<f64, JsError> {
        Ok(core_result(self.inner.count())? as f64)
    }

    /// Name, count, dimension and bit width, as JSON.
    pub fn stats(&self) -> Result<String, JsError> {
        let n = core_result(self.inner.count())?;
        wire::stats_json(
            self.inner.name(),
            n,
            self.inner.dimension(),
            self.inner.bit_width(),
        )
        .map_err(throw)
    }

    /// Sets the quantizer from a flat sample of `n * dimension` values.
    pub fn calibrate(&self, sample: &[f32]) -> Result<(), JsError> {
        core_result(self.inner.calibrate(sample))
    }

    /// The nearest documents as a JSON array of `{id, score, text, metadata}`. `filterJson` is an optional filter tree.
    pub fn search(
        &self,
        vector: &[f32],
        top_k: f64,
        filter_json: Option<String>,
    ) -> Result<String, JsError> {
        // A JavaScript number is a float: refuse a fraction or a value outside the safe integer range rather than
        // truncating it silently.
        if !(top_k.is_finite() && top_k.fract() == 0.0 && top_k.abs() <= 9_007_199_254_740_991.0) {
            return Err(throw(WireError::invalid_argument(format!(
                "topK must be a whole number, got {top_k}"
            ))));
        }
        let k = wire::parse_top_k(top_k as i64).map_err(throw)?;
        let filter = match filter_json {
            Some(text) => Some(wire::parse_filter(&text).map_err(throw)?),
            None => None,
        };
        let hits = core_result(self.inner.search(vector, k, filter.as_ref()))?;
        wire::hits_json(&hits).map_err(throw)
    }
}

/// A document id from JavaScript. Ids are whole numbers from 0 to 2^53 - 1, so every one is exact as a number.
fn whole_id(id: f64) -> Result<u64, JsError> {
    if !(id.is_finite() && id.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&id)) {
        return Err(throw(WireError::invalid_argument(format!(
            "id must be a whole number from 0 to 9007199254740991, got {id}"
        ))));
    }
    Ok(id as u64)
}
