//! Collections created with `keep_vectors`: exact reranking of the quantized candidates.

use std::fs;
use std::path::PathBuf;

use charms_core::{Filter, MetaValue, Record, VectorDB};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("charms-keep-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

struct Lcg(u64);

impl Lcg {
    fn next_f32(&mut self) -> f32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 40) as f32) / ((1u64 << 24) as f32)
    }
    fn vector(&mut self, dim: usize) -> Vec<f32> {
        let v: Vec<f32> = (0..dim).map(|_| self.next_f32() * 2.0 - 1.0).collect();
        let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        v.iter().map(|x| x / n).collect()
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// The exact top-k ids among `keep`, by inner product with the original vectors.
fn exact_top(vectors: &[Vec<f32>], q: &[f32], k: usize, keep: impl Fn(u64) -> bool) -> Vec<u64> {
    let mut scored: Vec<(f32, u64)> = vectors
        .iter()
        .enumerate()
        .filter(|(id, _)| keep(*id as u64))
        .map(|(id, v)| (dot(v, q), id as u64))
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().take(k).map(|(_, id)| id).collect()
}

#[test]
fn kept_vectors_give_exact_top_k_and_exact_scores() {
    const N: usize = 3000;
    const DIM: usize = 384;
    const K: usize = 10;
    let dir = temp_dir("exact");
    let db = VectorDB::open(&dir).unwrap();
    let c = db
        .create_collection_with("docs", Some(DIM), 4, true)
        .unwrap();
    let mut rng = Lcg(5);
    let vectors: Vec<Vec<f32>> = (0..N).map(|_| rng.vector(DIM)).collect();
    let records: Vec<Record> = (0..N)
        .map(|id| Record {
            id: id as u64,
            vector: vectors[id].clone(),
            text: format!("doc-{id}"),
            metadata: vec![],
        })
        .collect();
    for chunk in records.chunks(500) {
        c.add_many(chunk).unwrap();
    }

    let mut found = 0usize;
    let queries = 40;
    let q_rng = &mut Lcg(77);
    for _ in 0..queries {
        let q = q_rng.vector(DIM);
        let hits = c.search(&q, K, None).unwrap();
        let truth = exact_top(&vectors, &q, K, |_| true);
        found += hits.iter().filter(|h| truth.contains(&h.id)).count();
        for h in &hits {
            let exact = dot(&vectors[h.id as usize], &q);
            assert!(
                (h.score - exact).abs() < 1e-4,
                "score {} is not the exact inner product {exact}",
                h.score
            );
        }
    }
    let recall = found as f64 / (queries * K) as f64;
    eprintln!("kept vectors, 4 bits, {N} x {DIM}: recall@{K} {recall:.3}");
    assert!(recall >= 0.99, "recall {recall:.3} is below 0.99");
    drop(c);
    drop(db);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn kept_vectors_stay_exact_under_a_filter() {
    const N: u64 = 4000;
    const DIM: usize = 128;
    const K: usize = 10;
    let dir = temp_dir("filtered");
    let db = VectorDB::open(&dir).unwrap();
    let c = db
        .create_collection_with("docs", Some(DIM), 4, true)
        .unwrap();
    let mut rng = Lcg(9);
    let vectors: Vec<Vec<f32>> = (0..N).map(|_| rng.vector(DIM)).collect();
    let records: Vec<Record> = (0..N)
        .map(|id| Record {
            id,
            vector: vectors[id as usize].clone(),
            text: String::new(),
            metadata: vec![("bucket".into(), MetaValue::Integer((id % 20) as i64))],
        })
        .collect();
    for chunk in records.chunks(500) {
        c.add_many(chunk).unwrap();
    }
    let filter = Filter::Eq {
        field: "bucket".into(),
        value: MetaValue::Integer(3),
    };
    let q = Lcg(10).vector(DIM);
    let hits = c.search(&q, K, Some(&filter)).unwrap();
    let truth = exact_top(&vectors, &q, K, |id| id % 20 == 3);
    let got: Vec<u64> = hits.iter().map(|h| h.id).collect();
    assert_eq!(
        got, truth,
        "filtered kept-vector search differs from the exact top-k of the matches"
    );
    drop(c);
    drop(db);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn kept_vectors_survive_deletes_compaction_and_reopen() {
    const N: u64 = 9000;
    const DIM: usize = 64;
    const K: usize = 10;
    let dir = temp_dir("compact");
    let vectors: Vec<Vec<f32>> = {
        let mut rng = Lcg(21);
        (0..N).map(|_| rng.vector(DIM)).collect()
    };
    {
        let db = VectorDB::open(&dir).unwrap();
        let c = db
            .create_collection_with("docs", Some(DIM), 4, true)
            .unwrap();
        let records: Vec<Record> = (0..N)
            .map(|id| Record {
                id,
                vector: vectors[id as usize].clone(),
                text: format!("doc-{id}"),
                metadata: vec![],
            })
            .collect();
        for chunk in records.chunks(1000) {
            c.add_many(chunk).unwrap();
        }
        // Delete the first 5,000, so dead rows pass the compaction threshold.
        let doomed: Vec<u64> = (0..5000).collect();
        c.delete_many(&doomed).unwrap();
    }
    let db = VectorDB::open(&dir).unwrap();
    let c = db.get_collection("docs").unwrap();
    let q = Lcg(22).vector(DIM);
    let hits = c.search(&q, K, None).unwrap();
    let truth = exact_top(&vectors, &q, K, |id| id >= 5000);
    let got: Vec<u64> = hits.iter().map(|h| h.id).collect();
    assert_eq!(
        got, truth,
        "after compaction and reopen, the kept vectors must still rank exactly"
    );
    assert!(
        hits.iter().all(|h| h.id >= 5000),
        "a deleted document came back"
    );
    drop(c);
    drop(db);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_plain_collection_stores_no_vectors_in_its_log() {
    const DIM: usize = 256;
    const N: u64 = 200;
    let dir = temp_dir("plain");
    let db = VectorDB::open(&dir).unwrap();
    let plain = db.create_collection("plain", Some(DIM), 4).unwrap();
    let kept = db
        .create_collection_with("kept", Some(DIM), 4, true)
        .unwrap();
    let mut rng = Lcg(31);
    let records: Vec<Record> = (0..N)
        .map(|id| Record {
            id,
            vector: rng.vector(DIM),
            text: format!("doc-{id}"),
            metadata: vec![],
        })
        .collect();
    plain.add_many(&records).unwrap();
    kept.add_many(&records).unwrap();
    let log = |name: &str| {
        fs::metadata(dir.join("docs").join(format!("{name}.cdocs")))
            .or_else(|_| fs::metadata(dir.join("docs").join(format!("{name}.zdocs"))))
            .unwrap()
            .len()
    };
    let extra = log("kept") - log("plain");
    // Each kept vector adds a 4-byte count and 4 bytes per dimension.
    let expected = N * (4 + 4 * DIM as u64);
    assert_eq!(
        extra, expected,
        "the kept log is larger by the vectors and nothing else"
    );
    drop(plain);
    drop(kept);
    drop(db);
    let _ = fs::remove_dir_all(&dir);
}
