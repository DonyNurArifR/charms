//! The in-memory database (`VectorDB::in_memory`), which the browser build uses. Its results must match a database on
//! disk given the same data, since the search and the filters are the same code.

use charms_core::collection::Record;
use charms_core::{CharmsError, Filter, MetaValue, VectorDB};

fn vec_of(seed: u64, dim: usize) -> Vec<f32> {
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut v: Vec<f32> = (0..dim)
        .map(|_| {
            s = s
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((s >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
        })
        .collect();
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    for x in &mut v {
        *x /= norm;
    }
    v
}

fn meta(i: u64) -> Vec<(String, MetaValue)> {
    vec![
        (
            "tenant".into(),
            MetaValue::Text(if i.is_multiple_of(3) { "A" } else { "B" }.into()),
        ),
        ("price".into(), MetaValue::Float(i as f64 * 10.0)),
        ("count".into(), MetaValue::Integer(i as i64)),
        ("active".into(), MetaValue::Boolean(i.is_multiple_of(2))),
    ]
}

fn records(n: u64, dim: usize) -> Vec<Record> {
    (0..n)
        .map(|i| Record {
            id: i,
            vector: vec_of(i, dim),
            text: format!("doc {i}"),
            metadata: meta(i),
        })
        .collect()
}

#[test]
fn in_memory_search_matches_a_database_on_disk() {
    let dir = std::env::temp_dir().join(format!("charms-mem-parity-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let disk = VectorDB::open(&dir).unwrap();
    let mem = VectorDB::in_memory();
    let dc = disk.create_collection("docs", Some(16), 4).unwrap();
    let mc = mem.create_collection("docs", Some(16), 4).unwrap();
    let rows = records(300, 16);
    dc.add_many(&rows).unwrap();
    mc.add_many(&rows).unwrap();

    let filter = Filter::And(vec![
        Filter::Eq {
            field: "tenant".into(),
            value: MetaValue::Text("A".into()),
        },
        Filter::Gte {
            field: "price".into(),
            value: MetaValue::Float(500.0),
        },
    ]);
    for q in 0..10 {
        let query = vec_of(10_000 + q, 16);
        let d = dc.search(&query, 10, None).unwrap();
        let m = mc.search(&query, 10, None).unwrap();
        let dids: Vec<u64> = d.iter().map(|h| h.id).collect();
        let mids: Vec<u64> = m.iter().map(|h| h.id).collect();
        assert_eq!(dids, mids, "unfiltered ids differ for query {q}");
        for (a, b) in d.iter().zip(&m) {
            assert_eq!(a.score.to_bits(), b.score.to_bits(), "score differs");
            assert_eq!(a.text, b.text);
            assert_eq!(a.metadata, b.metadata);
        }
        let df: Vec<u64> = dc
            .search(&query, 10, Some(&filter))
            .unwrap()
            .iter()
            .map(|h| h.id)
            .collect();
        let mf: Vec<u64> = mc
            .search(&query, 10, Some(&filter))
            .unwrap()
            .iter()
            .map(|h| h.id)
            .collect();
        assert_eq!(df, mf, "filtered ids differ for query {q}");
    }
    drop(disk);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn in_memory_keeps_documents_and_metadata_types() {
    let db = VectorDB::in_memory();
    let c = db.create_collection("docs", Some(4), 4).unwrap();
    let when = chrono::DateTime::from_timestamp_micros(1_767_225_600_123_456).unwrap();
    c.add(
        1,
        &[1.0, 0.0, 0.0, 0.0],
        "hello",
        vec![
            ("tenant".into(), MetaValue::Text("A".into())),
            ("when".into(), MetaValue::Timestamp(when)),
            ("n".into(), MetaValue::Integer(i64::MAX)),
        ],
    )
    .unwrap();
    let doc = c.get(1).unwrap().unwrap();
    assert_eq!(doc.text, "hello");
    assert!(
        doc.metadata
            .iter()
            .any(|(k, v)| k == "when" && *v == MetaValue::Timestamp(when))
    );
    assert!(
        doc.metadata
            .iter()
            .any(|(k, v)| k == "n" && *v == MetaValue::Integer(i64::MAX))
    );
    assert_eq!(c.count().unwrap(), 1);
}

#[test]
fn in_memory_deletes_and_counts() {
    let db = VectorDB::in_memory();
    let c = db.create_collection("docs", Some(8), 4).unwrap();
    c.add_many(&records(50, 8)).unwrap();
    assert_eq!(c.count().unwrap(), 50);
    c.delete(7).unwrap();
    c.delete(8).unwrap();
    assert_eq!(c.count().unwrap(), 48);
    assert!(c.get(7).unwrap().is_none());
    let hits = c.search(&vec_of(7, 8), 50, None).unwrap();
    assert!(hits.iter().all(|h| h.id != 7 && h.id != 8));
}

#[test]
fn in_memory_keeps_vectors_and_reranks_exactly() {
    let db = VectorDB::in_memory();
    let c = db
        .create_collection_with("docs", Some(16), 4, true)
        .unwrap();
    c.add_many(&records(400, 16)).unwrap();
    let q = vec_of(99, 16);
    let hits = c.search(&q, 5, None).unwrap();
    let mut exact: Vec<(f32, u64)> = (0..400u64)
        .map(|i| {
            let v = vec_of(i, 16);
            (q.iter().zip(&v).map(|(a, b)| a * b).sum::<f32>(), i)
        })
        .collect();
    exact.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let want: Vec<u64> = exact.iter().take(5).map(|e| e.1).collect();
    let got: Vec<u64> = hits.iter().map(|h| h.id).collect();
    assert_eq!(got, want);
}

#[test]
fn in_memory_collections_can_be_listed_dropped_and_recreated() {
    let db = VectorDB::in_memory();
    db.create_collection("a", Some(8), 4).unwrap();
    db.create_collection("b", None, 2).unwrap();
    assert_eq!(
        db.list_collections().unwrap(),
        vec!["a".to_string(), "b".to_string()]
    );
    db.drop_collection("a").unwrap();
    assert_eq!(db.list_collections().unwrap(), vec!["b".to_string()]);
    let again = db.create_collection("a", Some(8), 4).unwrap();
    assert_eq!(again.count().unwrap(), 0);
    assert!(matches!(
        db.create_collection("a", Some(8), 4),
        Err(CharmsError::CollectionAlreadyExists(_))
    ));
}

#[test]
fn in_memory_refuses_bad_input_as_a_disk_database_does() {
    let db = VectorDB::in_memory();
    let c = db.create_collection("docs", Some(3), 4).unwrap();
    c.add(1, &[1.0, 0.0, 0.0], "a", vec![]).unwrap();
    assert!(matches!(
        c.add(1, &[0.0, 1.0, 0.0], "dup", vec![]),
        Err(CharmsError::DuplicateId(1))
    ));
    assert!(matches!(
        c.add(2, &[1.0, 0.0], "short", vec![]),
        Err(CharmsError::DimensionMismatch { .. })
    ));
}

#[test]
fn in_memory_flush_and_rebuild_have_nothing_to_do() {
    let db = VectorDB::in_memory();
    let c = db.create_collection("docs", Some(8), 4).unwrap();
    c.add_many(&records(20, 8)).unwrap();
    db.flush().unwrap();
    let report = db.get_collection("docs").unwrap().reconcile().unwrap();
    assert_eq!(report.orphaned_rows_removed, 0);
    assert_eq!(report.orphaned_vectors_removed, 0);
    assert_eq!(c.count().unwrap(), 20);
}
