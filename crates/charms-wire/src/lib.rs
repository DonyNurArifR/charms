//! The JSON wire format shared by the JavaScript bindings.
//!
//! Structured values (metadata, filters, results) cross into JavaScript as JSON text, and `node/index.js` gives the
//! typed API. This crate holds the parsing and validation, so each binding only moves bytes and maps errors to its own
//! error type. Errors are `CODE|message`; see [`WireError`].

use charms_core as core;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

/// A failure at the boundary: a stable error code and a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireError {
    pub code: &'static str,
    pub message: String,
}

pub type WireResult<T> = Result<T, WireError>;

impl WireError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// A caller mistake: a bad argument, metadata or filter.
    pub fn invalid_argument(message: impl Into<String>) -> Self {
        Self::new("INVALID_ARGUMENT", message)
    }

    /// The database handle was closed.
    pub fn closed() -> Self {
        Self::new("DATABASE_CLOSED", "the database is closed")
    }

    /// A panic inside the core, or a poisoned lock.
    pub fn panicked(message: impl Into<String>) -> Self {
        Self::new("PANIC", message)
    }
}

impl std::fmt::Display for WireError {
    /// The form the bindings throw: `CODE|message`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}|{}", self.code, self.message)
    }
}

impl From<core::CharmsError> for WireError {
    fn from(e: core::CharmsError) -> Self {
        Self::new(error_code(&e), e.to_string())
    }
}

/// The error code for a core error. Mirrors the variant names of the other bindings.
pub fn error_code(e: &core::CharmsError) -> &'static str {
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

// ---------- values in ----------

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

fn to_core_value(v: &WireValue) -> WireResult<core::MetaValue> {
    Ok(match v {
        WireValue::Text { value } => core::MetaValue::Text(value.clone()),
        WireValue::Integer { value } => {
            core::MetaValue::Integer(value.parse::<i64>().map_err(|_| {
                WireError::invalid_argument(format!("integer {value} is out of 64-bit range"))
            })?)
        }
        WireValue::Float { value } => {
            if !value.is_finite() {
                return Err(WireError::new(
                    "INVALID_METADATA",
                    "float metadata must be finite (no NaN or infinity)",
                ));
            }
            core::MetaValue::Float(*value)
        }
        WireValue::Boolean { value } => core::MetaValue::Boolean(*value),
        WireValue::Timestamp { micros } => {
            let n: i64 = micros.parse().map_err(|_| {
                WireError::invalid_argument(format!(
                    "timestamp {micros} is not a number of microseconds"
                ))
            })?;
            let dt = DateTime::<Utc>::from_timestamp_micros(n).ok_or_else(|| {
                WireError::invalid_argument(format!("timestamp {micros} is out of range"))
            })?;
            core::MetaValue::Timestamp(dt)
        }
    })
}

fn to_core_metadata(entries: &[WireEntry]) -> WireResult<Vec<(String, core::MetaValue)>> {
    entries
        .iter()
        .map(|e| Ok((e.key.clone(), to_core_value(&e.value)?)))
        .collect()
}

fn to_core_filter(f: &WireFilter) -> WireResult<core::Filter> {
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
                .collect::<WireResult<_>>()?,
        },
        WireFilter::Nin { field, values } => F::Nin {
            field: field.clone(),
            values: values
                .iter()
                .map(to_core_value)
                .collect::<WireResult<_>>()?,
        },
        WireFilter::And { filters } => F::And(
            filters
                .iter()
                .map(to_core_filter)
                .collect::<WireResult<_>>()?,
        ),
        WireFilter::Or { filters } => F::Or(
            filters
                .iter()
                .map(to_core_filter)
                .collect::<WireResult<_>>()?,
        ),
        WireFilter::Not { filter } => F::Not(Box::new(to_core_filter(filter)?)),
    })
}

fn id_of(id: i64) -> WireResult<u64> {
    u64::try_from(id)
        .map_err(|_| WireError::invalid_argument(format!("id {id} must not be negative")))
}

/// Parses a JSON array of `{key, value}` metadata entries.
pub fn parse_metadata(json: &str) -> WireResult<Vec<(String, core::MetaValue)>> {
    let entries: Vec<WireEntry> = serde_json::from_str(json)
        .map_err(|e| WireError::invalid_argument(format!("metadata is not valid: {e}")))?;
    to_core_metadata(&entries)
}

/// Parses a JSON array of document ids (`[1, 2, 3]`), each of which must not be negative.
pub fn parse_ids_json(json: &str) -> WireResult<Vec<u64>> {
    let ids: Vec<i64> = serde_json::from_str(json)
        .map_err(|e| WireError::invalid_argument(format!("ids are not valid: {e}")))?;
    parse_ids(&ids)
}

/// Parses a JSON array of `{id, text, metadata}` records and splits `vectors` (flat, `dim` values per record) among them.
pub fn parse_records(json: &str, vectors: &[f32]) -> WireResult<Vec<core::collection::Record>> {
    let records: Vec<WireRecord> = serde_json::from_str(json)
        .map_err(|e| WireError::invalid_argument(format!("records are not valid: {e}")))?;
    if records.is_empty() {
        return Ok(Vec::new());
    }
    if !vectors.len().is_multiple_of(records.len()) {
        return Err(WireError::invalid_argument(format!(
            "{} vector values do not divide evenly among {} records",
            vectors.len(),
            records.len()
        )));
    }
    let dim = vectors.len() / records.len();
    records
        .iter()
        .enumerate()
        .map(|(i, r)| {
            Ok(core::collection::Record {
                id: id_of(r.id)?,
                vector: vectors[i * dim..(i + 1) * dim].to_vec(),
                text: r.text.clone(),
                metadata: to_core_metadata(&r.metadata)?,
            })
        })
        .collect()
}

/// One document id, which must not be negative.
pub fn parse_id(id: i64) -> WireResult<u64> {
    id_of(id)
}

/// Document ids, each of which must not be negative.
pub fn parse_ids(ids: &[i64]) -> WireResult<Vec<u64>> {
    ids.iter().map(|&i| id_of(i)).collect()
}

/// A filter tree as JSON.
pub fn parse_filter(json: &str) -> WireResult<core::Filter> {
    let wire: WireFilter = serde_json::from_str(json)
        .map_err(|e| WireError::invalid_argument(format!("filter is not valid: {e}")))?;
    to_core_filter(&wire)
}

/// The number of results asked for, which must be above zero.
pub fn parse_top_k(top_k: i64) -> WireResult<usize> {
    if top_k <= 0 {
        return Err(WireError::invalid_argument("topK must be above zero"));
    }
    // `as usize` would wrap on a 32-bit target (wasm32), turning 2^32 + 1 into 1. Refuse it instead.
    usize::try_from(top_k).map_err(|_| {
        WireError::invalid_argument(format!("topK {top_k} is too large for this platform"))
    })
}

// ---------- values out ----------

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

fn doc_out(row: &core::DocumentRow) -> Value {
    json!({ "id": row.id, "text": row.text, "metadata": metadata_out(&row.metadata) })
}

fn to_json(v: Value) -> WireResult<String> {
    serde_json::to_string(&v)
        .map_err(|e| WireError::invalid_argument(format!("could not encode the result: {e}")))
}

/// One document as JSON, or `null` when it does not exist.
pub fn doc_json(row: Option<&core::DocumentRow>) -> WireResult<Option<String>> {
    row.map(|r| to_json(doc_out(r))).transpose()
}

/// Documents as a JSON array.
pub fn docs_json(rows: &[core::DocumentRow]) -> WireResult<String> {
    to_json(Value::Array(rows.iter().map(doc_out).collect()))
}

/// Search hits as a JSON array of `{id, score, text, metadata}`.
pub fn hits_json(hits: &[core::collection::Hit]) -> WireResult<String> {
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

/// The repair counts of a reconciliation, as JSON.
pub fn repairs_json(r: &core::collection::RecoveryReport) -> WireResult<String> {
    to_json(json!({
        "orphanedRowsRemoved": r.orphaned_rows_removed,
        "orphanedVectorsRemoved": r.orphaned_vectors_removed,
    }))
}

/// A collection's name, count, dimension and bit width, as JSON.
pub fn stats_json(
    name: &str,
    count: usize,
    dimension: Option<usize>,
    bit_width: usize,
) -> WireResult<String> {
    to_json(json!({
        "name": name,
        "count": count,
        "dimension": dimension,
        "bitWidth": bit_width,
    }))
}

#[cfg(test)]
mod tests {
    use super::parse_top_k;

    #[test]
    fn top_k_must_be_positive() {
        assert!(parse_top_k(0).is_err());
        assert!(parse_top_k(-3).is_err());
        assert_eq!(parse_top_k(10).unwrap(), 10);
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn top_k_fits_on_a_64_bit_target() {
        assert_eq!(parse_top_k(i64::MAX).unwrap(), i64::MAX as usize);
    }

    #[cfg(target_pointer_width = "32")]
    #[test]
    fn top_k_beyond_32_bits_is_refused_not_wrapped() {
        assert!(parse_top_k((u32::MAX as i64) + 2).is_err());
        assert_eq!(parse_top_k(u32::MAX as i64).unwrap(), u32::MAX as usize);
    }
}
