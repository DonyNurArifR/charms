//! Randomized model test. A sequence of adds, batch adds, deletes, batch deletes, searches, flushes and reopens runs
//! against a collection that keeps its vectors, and against a simple model of the live documents. After every step the
//! count, every lookup and the exact top-k with exact scores must match the model. The sequence is fixed by its seed,
//! so a failure reproduces.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use charms_core::{Record, VectorDB};

const DIM: usize = 32;
const TOP_K: usize = 10;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("charms-model-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 16
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn unit_vector(&mut self) -> Vec<f32> {
        let v: Vec<f32> = (0..DIM)
            .map(|_| (self.below(2_000_001) as f32) / 1_000_000.0 - 1.0)
            .collect();
        let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        v.iter().map(|x| x / n).collect()
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// Exact top-k ids and scores over the model, best first.
fn exact_top(model: &BTreeMap<u64, Vec<f32>>, q: &[f32]) -> Vec<(u64, f32)> {
    let mut scored: Vec<(f32, u64)> = model.iter().map(|(id, v)| (dot(v, q), *id)).collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    scored
        .into_iter()
        .take(TOP_K)
        .map(|(s, id)| (id, s))
        .collect()
}

fn check_state(
    seed: u64,
    step: usize,
    c: &charms_core::Collection,
    model: &BTreeMap<u64, Vec<f32>>,
    rng: &mut Lcg,
) {
    let ctx = format!("seed {seed} step {step}");
    assert_eq!(c.count().unwrap(), model.len(), "count, {ctx}");
    // A few lookups of present and absent ids.
    for _ in 0..4 {
        let id = rng.below(400);
        let found = c.get(id).unwrap().is_some();
        assert_eq!(found, model.contains_key(&id), "get({id}), {ctx}");
    }
    if model.is_empty() {
        return;
    }
    let q = rng.unit_vector();
    let hits = c.search(&q, TOP_K, None).unwrap();
    let expected = exact_top(model, &q);
    let want = expected.len().min(TOP_K);
    assert_eq!(hits.len(), want, "result count, {ctx}");
    for (hit, (id, score)) in hits.iter().zip(&expected) {
        assert_eq!(hit.id, *id, "ranking, {ctx}");
        assert!(
            (hit.score - score).abs() < 1e-4,
            "score for {id}: {} vs {score}, {ctx}",
            hit.score
        );
    }
}

fn run(seed: u64, steps: usize) {
    let dir = temp_dir(&format!("seed{seed}"));
    let mut rng = Lcg(seed);
    let mut model: BTreeMap<u64, Vec<f32>> = BTreeMap::new();
    let mut db = VectorDB::open(&dir).unwrap();
    let mut c = db.create_collection_with("m", Some(DIM), 4, true).unwrap();
    for step in 0..steps {
        match rng.below(10) {
            // Single add of a new id.
            0 | 1 => {
                let id = rng.below(400);
                if let std::collections::btree_map::Entry::Vacant(slot) = model.entry(id) {
                    let v = rng.unit_vector();
                    c.add(id, &v, "t", vec![]).unwrap();
                    slot.insert(v);
                }
            }
            // Batch add of new ids.
            2 => {
                let mut records = Vec::new();
                for _ in 0..(1 + rng.below(20)) {
                    let id = rng.below(400);
                    if !model.contains_key(&id) && records.iter().all(|r: &Record| r.id != id) {
                        records.push(Record {
                            id,
                            vector: rng.unit_vector(),
                            text: "b".into(),
                            metadata: vec![],
                        });
                    }
                }
                if !records.is_empty() {
                    c.add_many(&records).unwrap();
                    for r in records {
                        model.insert(r.id, r.vector);
                    }
                }
            }
            // Single delete of a present id.
            3 => {
                if let Some(&id) = model
                    .keys()
                    .nth(rng.below(model.len().max(1) as u64) as usize)
                {
                    c.delete(id).unwrap();
                    model.remove(&id);
                }
            }
            // Batch delete of present ids.
            4 => {
                let ids: Vec<u64> = model
                    .keys()
                    .copied()
                    .filter(|_| rng.below(5) == 0)
                    .take(12)
                    .collect();
                if !ids.is_empty() {
                    assert_eq!(c.delete_many(&ids).unwrap(), ids.len());
                    for id in &ids {
                        model.remove(id);
                    }
                }
            }
            // Flush, then reopen: everything must come back exactly.
            5 => {
                c.flush().unwrap();
                drop(c);
                drop(db);
                db = VectorDB::open(&dir).unwrap();
                c = db.get_collection("m").unwrap();
                let _ = &c; // reopened handle is used by the checks below
            }
            _ => {}
        }
        check_state(seed, step, &c, &model, &mut rng);
    }
    drop(c);
    drop(db);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn random_operations_match_the_model_seed_1() {
    run(1, 400);
}

#[test]
fn random_operations_match_the_model_seed_2() {
    run(2, 400);
}

#[test]
fn random_operations_match_the_model_seed_3() {
    run(3, 400);
}

/// Copies a directory tree, file by file. A copy taken while the database is open is the disk image a crash
/// at that moment would leave: every written byte is in it, and nothing is flushed on its behalf.
fn copy_tree(from: &std::path::Path, to: &std::path::Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// Crash consistency. At random points the database directory is copied and the copy is opened, as after a crash
/// with nothing flushed. Every document from the last sync must be there, with its own vector. Nothing may appear
/// that was never added, and a document not touched since the last sync must hold the vector it had then.
fn run_crash(seed: u64, steps: usize) {
    use std::collections::BTreeSet;
    let dir = temp_dir(&format!("crash{seed}"));
    let copies = temp_dir(&format!("crash-copies{seed}"));
    let mut rng = Lcg(seed);
    let mut model: BTreeMap<u64, Vec<f32>> = BTreeMap::new();
    let mut ever: BTreeSet<u64> = BTreeSet::new();
    let mut durable: BTreeMap<u64, Vec<f32>> = BTreeMap::new();
    let mut touched: BTreeSet<u64> = BTreeSet::new();
    let db = VectorDB::open(&dir).unwrap();
    let c = db.create_collection_with("m", Some(DIM), 4, true).unwrap();
    let mut crashes = 0;
    for step in 0..steps {
        match rng.below(12) {
            0 | 1 => {
                let id = rng.below(300);
                if let std::collections::btree_map::Entry::Vacant(slot) = model.entry(id) {
                    let v = rng.unit_vector();
                    c.add(id, &v, &id.to_string(), vec![]).unwrap();
                    slot.insert(v);
                    ever.insert(id);
                    touched.insert(id);
                }
            }
            2 => {
                let mut records = Vec::new();
                for _ in 0..(1 + rng.below(16)) {
                    let id = rng.below(300);
                    if !model.contains_key(&id) && records.iter().all(|r: &Record| r.id != id) {
                        records.push(Record {
                            id,
                            vector: rng.unit_vector(),
                            text: id.to_string(),
                            metadata: vec![],
                        });
                    }
                }
                if !records.is_empty() {
                    c.add_many(&records).unwrap();
                    for r in records {
                        ever.insert(r.id);
                        model.insert(r.id, r.vector);
                    }
                    durable = model.clone();
                    touched.clear();
                }
            }
            3 => {
                if let Some(&id) = model
                    .keys()
                    .nth(rng.below(model.len().max(1) as u64) as usize)
                {
                    c.delete(id).unwrap();
                    model.remove(&id);
                    touched.insert(id);
                }
            }
            4 => {
                let ids: Vec<u64> = model
                    .keys()
                    .copied()
                    .filter(|_| rng.below(5) == 0)
                    .take(10)
                    .collect();
                if !ids.is_empty() {
                    c.delete_many(&ids).unwrap();
                    for id in &ids {
                        model.remove(id);
                        touched.insert(*id);
                    }
                    durable = model.clone();
                    touched.clear();
                }
            }
            5 => {
                c.flush().unwrap();
                durable = model.clone();
                touched.clear();
            }
            6 | 7 => {
                crashes += 1;
                let image = copies.join(format!("image-{step}"));
                copy_tree(&dir, &image);
                let cdb = VectorDB::open(&image).unwrap_or_else(|e| {
                    panic!("seed {seed} step {step}: the crash image does not open: {e}")
                });
                let cc = cdb.get_collection("m").unwrap();
                let mut present = BTreeSet::new();
                for id in 0..300u64 {
                    if cc.get(id).unwrap().is_some() {
                        present.insert(id);
                    }
                }
                let ctx = format!("seed {seed} step {step}");
                assert_eq!(cc.count().unwrap(), present.len(), "count, {ctx}");
                // A document deleted after the sync may legitimately be gone; one not touched since must be there.
                for id in durable.keys() {
                    if !touched.contains(id) {
                        assert!(present.contains(id), "durable {id} is missing, {ctx}");
                    }
                }
                for id in &present {
                    assert!(
                        ever.contains(id) && (durable.contains_key(id) || touched.contains(id)),
                        "unexpected document {id}, {ctx}"
                    );
                }
                for (id, v) in &durable {
                    if touched.contains(id) || !present.contains(id) {
                        continue;
                    }
                    let hits = cc.search(v, 1, None).unwrap();
                    assert_eq!(
                        hits.first().map(|h| h.id),
                        Some(*id),
                        "self-search {id}, {ctx}"
                    );
                    assert!((hits[0].score - 1.0).abs() < 1e-4, "self score {id}, {ctx}");
                }
                drop(cc);
                drop(cdb);
                fs::remove_dir_all(&image).ok();
            }
            _ => {}
        }
        check_state(seed, step, &c, &model, &mut rng);
    }
    assert!(crashes > 0, "seed {seed} never crashed");
    drop(c);
    drop(db);
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&copies).ok();
}

#[test]
fn crash_images_keep_every_synced_document_and_no_others_seed_1() {
    run_crash(11, 300);
}

#[test]
fn crash_images_keep_every_synced_document_and_no_others_seed_2() {
    run_crash(12, 300);
}

/// Filtered search. Each document carries `g = id % 3`; a filtered search must return the exact top-k among the
/// documents that match, with exact scores.
#[test]
fn filtered_searches_match_the_model() {
    use charms_core::{Filter, MetaValue};
    let dir = temp_dir("filtered");
    let mut rng = Lcg(21);
    let mut model: BTreeMap<u64, Vec<f32>> = BTreeMap::new();
    let db = VectorDB::open(&dir).unwrap();
    let c = db.create_collection_with("f", Some(DIM), 4, true).unwrap();
    for step in 0..300 {
        if rng.below(3) < 2 {
            let id = rng.below(300);
            if let std::collections::btree_map::Entry::Vacant(slot) = model.entry(id) {
                let v = rng.unit_vector();
                let g = (id % 3) as i64;
                c.add(id, &v, "f", vec![("g".into(), MetaValue::Integer(g))])
                    .unwrap();
                slot.insert(v);
            }
        } else if let Some(&id) = model
            .keys()
            .nth(rng.below(model.len().max(1) as u64) as usize)
        {
            c.delete(id).unwrap();
            model.remove(&id);
        }
        if model.is_empty() {
            continue;
        }
        let q = rng.unit_vector();
        for g in 0..3i64 {
            let filter = Filter::Eq {
                field: "g".into(),
                value: MetaValue::Integer(g),
            };
            let hits = c.search(&q, TOP_K, Some(&filter)).unwrap();
            let matching: BTreeMap<u64, Vec<f32>> = model
                .iter()
                .filter(|(id, _)| (**id % 3) as i64 == g)
                .map(|(id, v)| (*id, v.clone()))
                .collect();
            let expected = exact_top(&matching, &q);
            assert_eq!(hits.len(), expected.len(), "count, step {step} g {g}");
            for (hit, (id, score)) in hits.iter().zip(&expected) {
                assert_eq!(hit.id, *id, "ranking, step {step} g {g}");
                assert!((hit.score - score).abs() < 1e-4, "score, step {step} g {g}");
            }
        }
    }
    drop(c);
    drop(db);
    fs::remove_dir_all(&dir).ok();
}
