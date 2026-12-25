//! Host tests for the mobile layer. The same behaviour is checked on a device by the Android instrumented tests.

use super::*;

fn temp(tag: &str) -> String {
    let dir = std::env::temp_dir().join(format!("charms-mobile-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir.display().to_string()
}

fn text(key: &str, value: &str) -> MetaEntry {
    MetaEntry {
        key: key.into(),
        value: MetaValue::Text {
            value: value.into(),
        },
    }
}

const V: [f32; 3] = [1.0, 0.0, 0.0];

#[test]
fn add_search_and_get_round_trip() {
    let path = temp("roundtrip");
    let db = open_database(path.clone(), false).unwrap();
    let c = db.create_collection("docs".into(), Some(3), 4).unwrap();
    c.add(1, V.to_vec(), "hello".into(), vec![text("tenant", "A")])
        .unwrap();
    c.add(
        2,
        vec![0.0, 1.0, 0.0],
        "bye".into(),
        vec![text("tenant", "B")],
    )
    .unwrap();

    let hits = c.search(V.to_vec(), 1, None).unwrap();
    assert_eq!(hits[0].id, 1);
    assert_eq!(hits[0].text, "hello");
    assert_eq!(hits[0].metadata, vec![text("tenant", "A")]);

    let doc = c.get(2).unwrap().unwrap();
    assert_eq!(doc.text, "bye");
    assert!(c.get(99).unwrap().is_none());
    db.close_database().unwrap();
    std::fs::remove_dir_all(path).ok();
}

#[test]
fn filters_narrow_the_search() {
    let path = temp("filters");
    let db = open_database(path.clone(), false).unwrap();
    let c = db.create_collection("docs".into(), Some(3), 4).unwrap();
    c.add(1, V.to_vec(), "a".into(), vec![text("tenant", "A")])
        .unwrap();
    c.add(2, V.to_vec(), "b".into(), vec![text("tenant", "B")])
        .unwrap();
    c.add(3, V.to_vec(), "c".into(), vec![text("tenant", "A")])
        .unwrap();

    let only_a = Filter::Eq {
        field: "tenant".into(),
        value: MetaValue::Text { value: "A".into() },
    };
    let mut ids: Vec<u64> = c
        .search(V.to_vec(), 10, Some(only_a))
        .unwrap()
        .iter()
        .map(|h| h.id)
        .collect();
    ids.sort();
    assert_eq!(ids, vec![1, 3]);

    let not_a = Filter::Not {
        filter: Box::new(Filter::Eq {
            field: "tenant".into(),
            value: MetaValue::Text { value: "A".into() },
        }),
    };
    let ids: Vec<u64> = c
        .search(V.to_vec(), 10, Some(not_a))
        .unwrap()
        .iter()
        .map(|h| h.id)
        .collect();
    assert_eq!(ids, vec![2]);
    db.close_database().unwrap();
    std::fs::remove_dir_all(path).ok();
}

#[test]
fn every_metadata_type_survives_a_reopen() {
    let path = temp("types");
    let micros = 1_767_225_600_123_456_i64; // 2026-01-01T00:00:00.123456Z
    {
        let db = open_database(path.clone(), true).unwrap();
        let c = db.create_collection("docs".into(), Some(3), 4).unwrap();
        c.add(
            7,
            V.to_vec(),
            "typed".into(),
            vec![
                text("name", "x"),
                MetaEntry {
                    key: "n".into(),
                    value: MetaValue::Integer { value: -5 },
                },
                MetaEntry {
                    key: "f".into(),
                    value: MetaValue::Float { value: 2.5 },
                },
                MetaEntry {
                    key: "b".into(),
                    value: MetaValue::Boolean { value: true },
                },
                MetaEntry {
                    key: "t".into(),
                    value: MetaValue::Timestamp { micros },
                },
            ],
        )
        .unwrap();
        db.close_database().unwrap();
    }
    let db = open_database(path.clone(), false).unwrap();
    let doc = db
        .get_collection("docs".into())
        .unwrap()
        .get(7)
        .unwrap()
        .unwrap();
    let get = |k: &str| {
        doc.metadata
            .iter()
            .find(|e| e.key == k)
            .unwrap()
            .value
            .clone()
    };
    assert_eq!(get("n"), MetaValue::Integer { value: -5 });
    assert_eq!(get("f"), MetaValue::Float { value: 2.5 });
    assert_eq!(get("b"), MetaValue::Boolean { value: true });
    assert_eq!(get("t"), MetaValue::Timestamp { micros });
    db.close_database().unwrap();
    std::fs::remove_dir_all(path).ok();
}

#[test]
fn a_non_finite_float_is_refused_before_anything_is_written() {
    let path = temp("nan");
    let db = open_database(path.clone(), false).unwrap();
    let c = db.create_collection("docs".into(), Some(3), 4).unwrap();
    let bad = MetaEntry {
        key: "f".into(),
        value: MetaValue::Float { value: f64::NAN },
    };
    assert!(matches!(
        c.add(1, V.to_vec(), "x".into(), vec![bad]),
        Err(CharmsError::InvalidMetadata(_))
    ));
    assert_eq!(c.count().unwrap(), 0);
    db.close_database().unwrap();
    std::fs::remove_dir_all(path).ok();
}

#[test]
fn add_many_is_all_or_nothing() {
    let path = temp("many");
    let db = open_database(path.clone(), false).unwrap();
    let c = db.create_collection("docs".into(), Some(3), 4).unwrap();
    let good = Record {
        id: 1,
        vector: V.to_vec(),
        text: "a".into(),
        metadata: vec![],
    };
    let dup = Record {
        id: 1,
        vector: V.to_vec(),
        text: "dup".into(),
        metadata: vec![],
    };
    assert!(c.add_many(vec![good.clone(), dup]).is_err());
    assert_eq!(c.count().unwrap(), 0);
    assert_eq!(c.add_many(vec![good]).unwrap(), 1);
    assert_eq!(c.count().unwrap(), 1);
    db.close_database().unwrap();
    std::fs::remove_dir_all(path).ok();
}

#[test]
fn delete_and_delete_many() {
    let path = temp("delete");
    let db = open_database(path.clone(), false).unwrap();
    let c = db.create_collection("docs".into(), Some(3), 4).unwrap();
    for id in 1..=3 {
        c.add(id, V.to_vec(), "x".into(), vec![]).unwrap();
    }
    c.delete(1).unwrap();
    assert!(c.get(1).unwrap().is_none());
    assert_eq!(c.delete_many(vec![2, 3]).unwrap(), 2);
    assert_eq!(c.count().unwrap(), 0);
    db.close_database().unwrap();
    std::fs::remove_dir_all(path).ok();
}

#[test]
fn a_closed_database_refuses_calls_and_closing_twice_is_fine() {
    let path = temp("closed");
    let db = open_database(path.clone(), false).unwrap();
    let c = db.create_collection("docs".into(), Some(3), 4).unwrap();
    db.close_database().unwrap();
    db.close_database().unwrap();
    assert!(matches!(
        db.list_collections(),
        Err(CharmsError::DatabaseClosed)
    ));
    assert!(matches!(c.count(), Err(CharmsError::CollectionClosed(_))));
    std::fs::remove_dir_all(path).ok();
}

#[test]
fn agent_tools_take_and_return_json() {
    let path = temp("agent");
    let db = open_database(path.clone(), false).unwrap();
    let c = db.create_collection("products".into(), Some(3), 4).unwrap();
    c.add(
        1,
        V.to_vec(),
        "phone".into(),
        vec![text("tenant", "A"), text("category", "elec")],
    )
    .unwrap();
    c.add(
        2,
        vec![0.0, 1.0, 0.0],
        "shirt".into(),
        vec![text("tenant", "A"), text("category", "cloth")],
    )
    .unwrap();
    let scope = r#"{"tenant": "A"}"#.to_string();

    let describe: serde_json::Value =
        serde_json::from_str(&c.describe(Some(scope.clone())).unwrap()).unwrap();
    assert!(describe.get("fields").is_some());

    let values: serde_json::Value = serde_json::from_str(
        &c.find_values("category".into(), "elec".into(), 10, Some(scope.clone()))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(values[0]["value"], "elec");

    let r = c
        .retrieve(
            V.to_vec(),
            5,
            Some(r#"{"category": "elec"}"#.into()),
            Some(scope.clone()),
        )
        .unwrap();
    assert_eq!(r.hits.len(), 1);
    assert_eq!(r.hits[0].id, 1);

    // The model's filter cannot widen the caller's scope: a tenant that does not exist matches nothing.
    let other = c
        .retrieve(V.to_vec(), 5, None, Some(r#"{"tenant": "Z"}"#.into()))
        .unwrap();
    assert!(other.hits.is_empty());

    let spec: serde_json::Value =
        serde_json::from_str(&c.tool_spec("search_products".into(), Some(scope)).unwrap()).unwrap();
    assert_eq!(spec["name"], "search_products");
    assert!(!c.fields_prompt(None).unwrap().is_empty());
    db.close_database().unwrap();
    std::fs::remove_dir_all(path).ok();
}

#[test]
fn bad_json_and_bad_arguments_are_reported_not_panicked() {
    let path = temp("badjson");
    let db = open_database(path.clone(), false).unwrap();
    let c = db.create_collection("docs".into(), Some(3), 4).unwrap();
    assert!(matches!(
        c.describe(Some("{not json".into())),
        Err(CharmsError::InvalidArgument(_))
    ));
    assert!(matches!(
        c.search(V.to_vec(), 0, None),
        Err(CharmsError::InvalidArgument(_))
    ));
    assert!(matches!(
        c.add(1, vec![1.0, 2.0], "wrong size".into(), vec![]),
        Err(CharmsError::DimensionMismatch { .. })
    ));
    db.close_database().unwrap();
    std::fs::remove_dir_all(path).ok();
}

#[test]
fn stats_and_list_and_drop() {
    let path = temp("stats");
    let db = open_database(path.clone(), false).unwrap();
    let c = db.create_collection("docs".into(), Some(3), 4).unwrap();
    c.add(1, V.to_vec(), "x".into(), vec![]).unwrap();
    let s = c.stats().unwrap();
    assert_eq!(
        (s.name.as_str(), s.count, s.dimension, s.bit_width),
        ("docs", 1, Some(3), 4)
    );
    assert_eq!(db.list_collections().unwrap(), vec!["docs".to_string()]);
    db.drop_collection("docs".into()).unwrap();
    assert!(db.list_collections().unwrap().is_empty());
    db.close_database().unwrap();
    std::fs::remove_dir_all(path).ok();
}

#[test]
fn durable_open_and_recovery_report_are_available() {
    let path = temp("durable");
    let db = open_database(path.clone(), true).unwrap();
    let report = db.recovery_report().unwrap();
    assert_eq!(
        (
            report.orphaned_rows_removed,
            report.orphaned_vectors_removed
        ),
        (0, 0)
    );
    db.flush().unwrap();
    db.close_database().unwrap();
    std::fs::remove_dir_all(path).ok();
}

// ---- coverage for functions the device suites do not reach yet ----

#[test]
fn get_many_returns_only_the_documents_that_exist() {
    let path = temp("getmany");
    let db = open_database(path.clone(), false).unwrap();
    let c = db.create_collection("docs".into(), Some(3), 4).unwrap();
    c.add(1, V.to_vec(), "a".into(), vec![]).unwrap();
    c.add(2, V.to_vec(), "b".into(), vec![]).unwrap();
    let mut ids: Vec<u64> = c
        .get_many(vec![1, 2, 99])
        .unwrap()
        .iter()
        .map(|d| d.id)
        .collect();
    ids.sort();
    assert_eq!(ids, vec![1, 2]);
    db.close_database().unwrap();
    std::fs::remove_dir_all(path).ok();
}

#[test]
fn stats_track_deletes_and_the_collection_accessors() {
    let path = temp("stats-delete");
    let db = open_database(path.clone(), false).unwrap();
    let c = db.create_collection("docs".into(), Some(3), 2).unwrap();
    c.add(1, V.to_vec(), "a".into(), vec![]).unwrap();
    c.add(2, V.to_vec(), "b".into(), vec![]).unwrap();
    c.delete(1).unwrap();
    let s = c.stats().unwrap();
    assert_eq!((s.count, s.dimension, s.bit_width), (1, Some(3), 2));
    assert_eq!(
        (c.name().as_str(), c.dimension(), c.bit_width()),
        ("docs", Some(3), 2)
    );
    db.close_database().unwrap();
    std::fs::remove_dir_all(path).ok();
}

#[test]
fn calibrate_before_the_first_add_still_searches_correctly() {
    let path = temp("calibrate");
    let db = open_database(path.clone(), false).unwrap();
    let c = db.create_collection("docs".into(), Some(3), 4).unwrap();
    c.calibrate(vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0])
        .unwrap();
    c.add(1, V.to_vec(), "x".into(), vec![]).unwrap();
    c.add(2, vec![0.0, 1.0, 0.0], "y".into(), vec![]).unwrap();
    let hits = c.search(V.to_vec(), 1, None).unwrap();
    assert_eq!(hits[0].id, 1);
    db.close_database().unwrap();
    std::fs::remove_dir_all(path).ok();
}

#[test]
fn find_values_and_tool_spec_and_fields_prompt() {
    let path = temp("agent2");
    let db = open_database(path.clone(), false).unwrap();
    let c = db.create_collection("products".into(), Some(3), 4).unwrap();
    c.add(
        1,
        V.to_vec(),
        "phone".into(),
        vec![text("category", "electronics")],
    )
    .unwrap();
    c.add(
        2,
        vec![0.0, 1.0, 0.0],
        "shirt".into(),
        vec![text("category", "clothing")],
    )
    .unwrap();

    let values: serde_json::Value = serde_json::from_str(
        &c.find_values("category".into(), "elec".into(), 10, None)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(values[0]["value"], "electronics");

    let spec: serde_json::Value =
        serde_json::from_str(&c.tool_spec("search_products".into(), None).unwrap()).unwrap();
    assert_eq!(spec["name"], "search_products");

    assert!(c.fields_prompt(None).unwrap().contains("category"));
    db.close_database().unwrap();
    std::fs::remove_dir_all(path).ok();
}

#[test]
fn database_collection_management_and_path() {
    let path = temp("manage");
    let db = open_database(path.clone(), false).unwrap();
    assert!(db.path().unwrap().contains("charms-mobile-manage"));
    db.create_collection("a".into(), Some(3), 4).unwrap();
    db.create_collection("b".into(), Some(3), 4).unwrap();
    let mut names = db.list_collections().unwrap();
    names.sort();
    assert_eq!(names, vec!["a".to_string(), "b".to_string()]);
    assert_eq!(db.get_collection("a".into()).unwrap().name(), "a");
    assert!(db.get_collection("missing".into()).is_err());
    db.drop_collection("a".into()).unwrap();
    assert_eq!(db.list_collections().unwrap(), vec!["b".to_string()]);
    db.flush().unwrap();
    db.close_database().unwrap();
    std::fs::remove_dir_all(path).ok();
}

#[test]
fn rebuild_on_a_healthy_collection_removes_nothing() {
    let path = temp("rebuild");
    let db = open_database(path.clone(), false).unwrap();
    let c = db.create_collection("docs".into(), Some(3), 4).unwrap();
    c.add(1, V.to_vec(), "a".into(), vec![]).unwrap();
    let report = db.rebuild("docs".into()).unwrap();
    assert_eq!(
        (
            report.orphaned_rows_removed,
            report.orphaned_vectors_removed
        ),
        (0, 0)
    );
    assert_eq!(c.count().unwrap(), 1);
    db.close_database().unwrap();
    std::fs::remove_dir_all(path).ok();
}

#[test]
fn repair_on_a_healthy_collection_removes_nothing_and_reads_no_quarantine() {
    let path = temp("repair");
    let db = open_database(path.clone(), false).unwrap();
    db.create_collection("docs".into(), Some(3), 4)
        .unwrap()
        .add(1, V.to_vec(), "a".into(), vec![])
        .unwrap();
    db.close_database().unwrap();
    let report = repair_collection(path.clone(), "docs".into()).unwrap();
    assert_eq!(report.collection, "docs");
    assert!(report.documents_removed.is_empty());
    assert!(report.vectors_removed.is_empty());
    std::fs::remove_dir_all(path).ok();
}

#[test]
fn read_quarantine_of_a_missing_folder_is_an_error() {
    let missing = temp("no-quarantine");
    assert!(read_quarantine(missing).is_err());
}

#[test]
fn a_collection_that_keeps_vectors_scores_exactly() {
    let path = temp("keep");
    let db = open_database(path.clone(), false).unwrap();
    let c = db
        .create_collection_keeping_vectors("docs".into(), Some(3), 4, true)
        .unwrap();
    let query = vec![0.6, 0.8, 0.0];
    c.add(1, vec![0.6, 0.8, 0.0], "match".into(), vec![])
        .unwrap();
    c.add(2, vec![0.0, 1.0, 0.0], "other".into(), vec![])
        .unwrap();
    let hits = c.search(query.clone(), 2, None).unwrap();
    assert_eq!(hits[0].id, 1);
    // The score is the exact inner product, which is 0.6 * 0.6 + 0.8 * 0.8 = 1.0 for the stored vector.
    assert!(
        (hits[0].score - 1.0).abs() < 1e-5,
        "score was {}",
        hits[0].score
    );
    db.close_database().unwrap();
    std::fs::remove_dir_all(path).ok();
}
