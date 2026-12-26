//! 8-bit storage for kept vectors: the codec, recall against exact search, and durability across reopen.

use std::fs;
use std::path::PathBuf;

use charms_core::{CharmsError, Record, VectorDB, VectorStorage, docstore::quantize};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("charms-q8-{tag}-{}", std::process::id()));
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
    fn normal_ish(&mut self) -> f32 {
        (0..4).map(|_| self.next_f32()).sum::<f32>() - 2.0
    }
}

/// Unit vectors clustered around `centers` centres, so neighbours are distinguishable (random high-dimensional
/// vectors are nearly equidistant and would test nothing useful).
fn clustered(rng: &mut Lcg, n: usize, dim: usize, centers: usize) -> Vec<Vec<f32>> {
    let c: Vec<Vec<f32>> = (0..centers)
        .map(|_| (0..dim).map(|_| rng.normal_ish()).collect())
        .collect();
    (0..n)
        .map(|i| {
            let base = &c[i % centers];
            let v: Vec<f32> = base.iter().map(|x| x + 0.35 * rng.normal_ish()).collect();
            let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
            v.iter().map(|x| x / norm).collect()
        })
        .collect()
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn exact_top(vectors: &[Vec<f32>], q: &[f32], k: usize) -> Vec<u64> {
    let mut scored: Vec<(f32, u64)> = vectors
        .iter()
        .enumerate()
        .map(|(id, v)| (dot(v, q), id as u64))
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().take(k).map(|(_, id)| id).collect()
}

#[test]
fn quantized_values_are_within_half_a_step() {
    let mut rng = Lcg(11);
    for _ in 0..50 {
        let v: Vec<f32> = (0..64).map(|_| rng.normal_ish() * 3.0).collect();
        let (min, step, codes) = quantize(&v).unwrap();
        for (x, code) in v.iter().zip(&codes) {
            let decoded = min + f32::from(*code) * step;
            assert!(
                (decoded - x).abs() <= step / 2.0 + 1e-6,
                "{x} decoded to {decoded}, step {step}"
            );
        }
    }
}

#[test]
fn a_constant_vector_decodes_exactly() {
    let v = vec![0.25f32; 16];
    let (min, step, codes) = quantize(&v).unwrap();
    assert_eq!(step, 0.0);
    assert!(codes.iter().all(|&c| c == 0));
    assert_eq!(min, 0.25);
}

#[test]
fn non_finite_values_are_refused_by_the_codec() {
    assert!(matches!(
        quantize(&[1.0, f32::NAN]),
        Err(CharmsError::InvalidArgument(_))
    ));
    assert!(matches!(
        quantize(&[f32::INFINITY, 0.0]),
        Err(CharmsError::InvalidArgument(_))
    ));
}

#[test]
fn eight_bit_storage_needs_keep_vectors() {
    let dir = temp_dir("needs-keep");
    let db = VectorDB::open(&dir).unwrap();
    let err = db
        .create_collection_with_storage("docs", Some(8), 4, false, VectorStorage::Quantized8)
        .err()
        .expect("refused");
    assert!(matches!(err, CharmsError::InvalidConfig(_)));
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn eight_bit_rerank_keeps_recall_and_is_smaller_than_float32() {
    const N: usize = 4000;
    const DIM: usize = 384;
    const K: usize = 10;
    const QUERIES: usize = 100;
    let mut rng = Lcg(7);
    let vectors = clustered(&mut rng, N, DIM, 40);
    let queries = clustered(&mut rng, QUERIES, DIM, 40);
    let records = |vs: &[Vec<f32>]| -> Vec<Record> {
        vs.iter()
            .enumerate()
            .map(|(id, v)| Record {
                id: id as u64,
                vector: v.clone(),
                text: String::new(),
                metadata: vec![],
            })
            .collect()
    };

    let mut recalls = Vec::new();
    let mut sizes = Vec::new();
    for storage in [VectorStorage::Float32, VectorStorage::Quantized8] {
        let dir = temp_dir(&format!("recall-{storage:?}"));
        let db = VectorDB::open(&dir).unwrap();
        let c = db
            .create_collection_with_storage("docs", Some(DIM), 4, true, storage)
            .unwrap();
        c.add_many(&records(&vectors)).unwrap();
        let mut hits = 0;
        for q in &queries {
            let got: Vec<u64> = c.search(q, K, None).unwrap().iter().map(|h| h.id).collect();
            let exact = exact_top(&vectors, q, K);
            hits += got.iter().filter(|id| exact.contains(id)).count();
        }
        recalls.push(hits as f64 / (QUERIES * K) as f64);
        drop(c);
        drop(db);
        sizes.push(dir_size(&dir));
        fs::remove_dir_all(&dir).ok();
    }
    let (exact_recall, q8_recall) = (recalls[0], recalls[1]);
    eprintln!(
        "recall float32={exact_recall:.4} q8={q8_recall:.4} bytes float32={} q8={}",
        sizes[0], sizes[1]
    );
    assert!(exact_recall >= 0.99, "float32 rerank recall {exact_recall}");
    assert!(q8_recall >= 0.97, "8-bit rerank recall {q8_recall}");
    // The vector bytes shrink about 4x. The log also holds the text and metadata, so compare the whole directory with
    // a generous bound: the 8-bit store must be clearly smaller.
    assert!(
        sizes[1] < sizes[0],
        "8-bit store {} bytes is not smaller than float32 {} bytes",
        sizes[1],
        sizes[0]
    );
}

#[test]
fn eight_bit_collection_reopens_with_the_same_results() {
    const N: usize = 600;
    const DIM: usize = 64;
    let dir = temp_dir("reopen");
    let mut rng = Lcg(3);
    let vectors = clustered(&mut rng, N, DIM, 12);
    let q = vectors[17].clone();
    let before: Vec<(u64, f32)>;
    {
        let db = VectorDB::open(&dir).unwrap();
        let c = db
            .create_collection_with_storage("docs", Some(DIM), 4, true, VectorStorage::Quantized8)
            .unwrap();
        let records: Vec<Record> = vectors
            .iter()
            .enumerate()
            .map(|(id, v)| Record {
                id: id as u64,
                vector: v.clone(),
                text: String::new(),
                metadata: vec![],
            })
            .collect();
        c.add_many(&records).unwrap();
        before = c
            .search(&q, 5, None)
            .unwrap()
            .iter()
            .map(|h| (h.id, h.score))
            .collect();
    }
    let db = VectorDB::open(&dir).unwrap();
    let c = db.get_collection("docs").unwrap();
    let after: Vec<(u64, f32)> = c
        .search(&q, 5, None)
        .unwrap()
        .iter()
        .map(|h| (h.id, h.score))
        .collect();
    assert_eq!(
        before, after,
        "reopened 8-bit collection returns different results"
    );
    assert_eq!(
        before[0].0, 17,
        "the query's own vector is its nearest neighbour"
    );
    fs::remove_dir_all(&dir).ok();
}

fn dir_size(path: &std::path::Path) -> u64 {
    fs::read_dir(path)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| {
                    let p = e.path();
                    if p.is_dir() {
                        dir_size(&p)
                    } else {
                        e.metadata().map(|m| m.len()).unwrap_or(0)
                    }
                })
                .sum()
        })
        .unwrap_or(0)
}

#[test]
fn eight_bit_collection_survives_compaction_and_reopen() {
    const N: usize = 6000;
    const DIM: usize = 64;
    const K: usize = 10;
    let dir = temp_dir("compact");
    let mut rng = Lcg(9);
    let vectors = clustered(&mut rng, N, DIM, 30);
    let survivors: Vec<usize> = (5000..N).collect();
    {
        let db = VectorDB::open(&dir).unwrap();
        let c = db
            .create_collection_with_storage("docs", Some(DIM), 4, true, VectorStorage::Quantized8)
            .unwrap();
        let records: Vec<Record> = vectors
            .iter()
            .enumerate()
            .map(|(id, v)| Record {
                id: id as u64,
                vector: v.clone(),
                text: String::new(),
                metadata: vec![],
            })
            .collect();
        c.add_many(&records).unwrap();
        let doomed: Vec<u64> = (0..5000u64).collect();
        assert_eq!(c.delete_many(&doomed).unwrap(), 5000);
        db.flush().unwrap();
    }
    let db = VectorDB::open(&dir).unwrap();
    let c = db.get_collection("docs").unwrap();
    assert_eq!(c.count().unwrap(), survivors.len());
    let survivor_vectors: Vec<Vec<f32>> = survivors.iter().map(|&i| vectors[i].clone()).collect();
    let mut hits = 0;
    let queries = 50;
    for qi in 0..queries {
        let q = &survivor_vectors[qi * 7 % survivor_vectors.len()];
        let got: Vec<u64> = c.search(q, K, None).unwrap().iter().map(|h| h.id).collect();
        let exact: Vec<u64> = exact_top(&survivor_vectors, q, K)
            .into_iter()
            .map(|i| survivors[i as usize] as u64)
            .collect();
        assert!(
            got.iter().all(|id| *id >= 5000),
            "a deleted document came back: {got:?}"
        );
        hits += got.iter().filter(|id| exact.contains(id)).count();
    }
    let recall = hits as f64 / (queries * K) as f64;
    assert!(recall >= 0.97, "recall after compaction {recall}");
    assert!(db.recovery_report().is_clean());
    fs::remove_dir_all(&dir).ok();
}
