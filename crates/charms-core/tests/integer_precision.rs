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
