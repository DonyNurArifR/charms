//! Mixed integer and float comparisons must be exact. Above 2^53 an `i64` has no exact `f64`, so comparing
//! them through `f64` matches the wrong documents.

use std::fs;
use std::path::PathBuf;

use charms_core::{Filter, MetaValue, VectorDB};

const BIG: i64 = 1 << 53; // 9007199254740992, exact as f64

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("charms-int-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

/// Documents 1, 2 and 3 with n = 2^53, 2^53 + 1 and 2^53 + 2 (an integer field).
fn fixture(tag: &str) -> (PathBuf, VectorDB) {
    let dir = temp_dir(tag);
    let db = VectorDB::open(&dir).unwrap();
    let c = db.create_collection("c", Some(4), 4).unwrap();
    for (id, n) in [(1u64, BIG), (2, BIG + 1), (3, BIG + 2)] {
        c.add(
            id,
            &[1.0, 0.0, 0.0, 0.0],
            "d",
            vec![("n".to_string(), MetaValue::Integer(n))],
        )
        .unwrap();
    }
    (dir, db)
}

fn ids(db: &VectorDB, filter: Filter) -> Vec<u64> {
    let c = db.get_collection("c").unwrap();
    let mut ids: Vec<u64> = c
        .search(&[1.0, 0.0, 0.0, 0.0], 10, Some(&filter))
        .unwrap()
        .iter()
        .map(|h| h.id)
        .collect();
    ids.sort_unstable();
    ids
}

#[test]
fn float_equality_on_an_integer_field_is_exact_above_2_53() {
    let (dir, db) = fixture("eq");
    // 2^53 + 1 is not 2^53 as a float: only document 1 matches.
    let got = ids(
        &db,
        Filter::Eq {
            field: "n".into(),
            value: MetaValue::Float(BIG as f64),
        },
    );
    assert_eq!(got, vec![1]);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn float_range_on_an_integer_field_is_exact_above_2_53() {
    let (dir, db) = fixture("gt");
    // n > 2^53 as a float: documents 2 and 3 (2^53 + 1 and 2^53 + 2 are both above it).
    let got = ids(
        &db,
        Filter::Gt {
            field: "n".into(),
            value: MetaValue::Float(BIG as f64),
        },
    );
    assert_eq!(got, vec![2, 3]);
    fs::remove_dir_all(&dir).ok();
}

// Writing an integer into a float field. Integers up to 2^53 are exact as f64 and are stored. Larger ones would be
// rounded silently, so they are refused, and nothing is stored.

use charms_core::{CharmsError, Record};

fn float_collection(tag: &str) -> (PathBuf, VectorDB) {
    let dir = temp_dir(tag);
    let db = VectorDB::open(&dir).unwrap();
    let c = db.create_collection("c", Some(4), 4).unwrap();
    // The schema is fixed by a first document with a float field.
    c.add(
        0,
        &[1.0, 0.0, 0.0, 0.0],
        "d",
        vec![("n".to_string(), MetaValue::Float(0.5))],
    )
    .unwrap();
    (dir, db)
}

fn add_int(db: &VectorDB, id: u64, n: i64) -> Result<(), CharmsError> {
    let c = db.get_collection("c").unwrap();
    c.add(
        id,
        &[1.0, 0.0, 0.0, 0.0],
        "d",
        vec![("n".to_string(), MetaValue::Integer(n))],
    )
}

#[test]
fn integers_up_to_2_53_are_stored_in_a_float_field() {
    let (dir, db) = float_collection("edge-ok");
    add_int(&db, 1, BIG).unwrap();
    add_int(&db, 2, -BIG).unwrap();
    let c = db.get_collection("c").unwrap();
    assert_eq!(c.count().unwrap(), 3);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn integers_past_2_53_are_refused_and_nothing_is_stored() {
    let (dir, db) = float_collection("edge-refused");
    for n in [BIG + 1, -(BIG + 1), i64::MAX, i64::MIN] {
        assert!(
            matches!(add_int(&db, 9, n), Err(CharmsError::InvalidMetadata(_))),
            "{n} should be refused"
        );
    }
    let c = db.get_collection("c").unwrap();
    assert_eq!(c.count().unwrap(), 1, "only the schema document is stored");
    // The collection still accepts valid writes after a refusal.
    add_int(&db, 2, 7).unwrap();
    assert_eq!(c.count().unwrap(), 2);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_refused_value_in_a_batch_refuses_the_whole_batch() {
    let (dir, db) = float_collection("edge-batch");
    let c = db.get_collection("c").unwrap();
    let record = |id: u64, n: i64| Record {
        id,
        vector: vec![1.0, 0.0, 0.0, 0.0],
        text: "d".into(),
        metadata: vec![("n".to_string(), MetaValue::Integer(n))],
    };
    let batch = [record(10, 1), record(11, BIG + 1), record(12, 2)];
    assert!(matches!(
        c.add_many(&batch),
        Err(CharmsError::InvalidMetadata(_))
    ));
    assert_eq!(c.count().unwrap(), 1, "no record of the batch is stored");
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn an_integer_field_keeps_values_past_2_53_exactly() {
    // The first document defines the field as an integer, so nothing is converted.
    let dir = temp_dir("edge-int-field");
    let db = VectorDB::open(&dir).unwrap();
    let c = db.create_collection("c", Some(4), 4).unwrap();
    c.add(
        1,
        &[1.0, 0.0, 0.0, 0.0],
        "d",
        vec![("n".to_string(), MetaValue::Integer(BIG + 1))],
    )
    .unwrap();
    let hits = c
        .search(
            &[1.0, 0.0, 0.0, 0.0],
            10,
            Some(&Filter::Eq {
                field: "n".into(),
                value: MetaValue::Integer(BIG + 1),
            }),
        )
        .unwrap();
    assert_eq!(hits.iter().map(|h| h.id).collect::<Vec<_>>(), vec![1]);
    fs::remove_dir_all(&dir).ok();
}
