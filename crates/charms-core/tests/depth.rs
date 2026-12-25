//! Deeper checks of the core on real files: byte-level corruption, search quality, and edge inputs.
//! These use only the public API and temporary folders.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use charms_core::collection::MAX_ID;
use charms_core::{CharmsError, MetaValue, VectorDB, read_quarantine, repair_collection};

const DIM: usize = 16;
const DOCS: u64 = 12;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("charms-depth-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

/// Deterministic pseudo-random numbers in [0, 1), so failures reproduce.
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
        normalize(&v)
    }
}

fn normalize(v: &[f32]) -> Vec<f32> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    v.iter().map(|x| x / n).collect()
}

fn vector_for(id: u64) -> Vec<f32> {
    Lcg(id.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1).vector(DIM)
}

fn tenant(id: u64) -> &'static str {
    if id.is_multiple_of(2) { "even" } else { "odd" }
}

/// The expected contents of the test database: id -> (text, metadata).
type Expected = BTreeMap<u64, (String, Vec<(String, MetaValue)>)>;

/// Builds a small database and returns its expected contents.
fn build(dir: &Path) -> Expected {
    let mut expected = BTreeMap::new();
    let db = VectorDB::open(dir).unwrap();
    let c = db.create_collection("docs", Some(DIM), 4).unwrap();
    for id in 0..DOCS {
        let text = format!("doc-{id}");
        let meta = vec![
            (
                "tenant".to_string(),
                MetaValue::Text(tenant(id).to_string()),
            ),
            ("n".to_string(), MetaValue::Integer(id as i64)),
        ];
        c.add(id, &vector_for(id), &text, meta.clone()).unwrap();
        expected.insert(id, (text, meta));
    }
    expected
}

fn copy_dir(src: &Path, dst: &Path) {
    let _ = fs::remove_dir_all(dst);
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let to = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &to);
        } else {
            fs::copy(entry.path(), &to).unwrap();
        }
    }
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let p = entry.unwrap().path();
        if p.is_dir() {
            out.extend(files_under(&p));
        } else {
            out.push(p);
        }
    }
    out.sort();
    out
}

/// The invariant under corruption: opening may fail, but it must not panic, and anything it returns must be
/// exactly what was written. It must never return a document with different text or metadata.
fn check_after_damage(copy: &Path, expected: &Expected, context: &str) {
    let db = match VectorDB::open(copy) {
        Ok(db) => db,
        Err(e) => {
            assert!(
                !matches!(e, CharmsError::Panic(_)),
                "{context}: open panicked: {e}"
            );
            return;
        }
    };
    let c = match db.get_collection("docs") {
        Ok(c) => c,
        Err(e) => {
            assert!(
                !matches!(e, CharmsError::Panic(_)),
                "{context}: get_collection panicked: {e}"
            );
            return;
        }
    };
    let ids: Vec<u64> = expected.keys().copied().collect();
    match c.get_many(&ids) {
        Ok(rows) => {
            for row in rows {
                let (text, meta) = expected
                    .get(&row.id)
                    .unwrap_or_else(|| panic!("{context}: returned unknown id {}", row.id));
                assert_eq!(&row.text, text, "{context}: wrong text for id {}", row.id);
                assert_eq!(
                    &row.metadata, meta,
                    "{context}: wrong metadata for id {}",
                    row.id
                );
            }
        }
        Err(e) => assert!(
            !matches!(e, CharmsError::Panic(_)),
            "{context}: get_many panicked: {e}"
        ),
    }
    match c.search(&vector_for(0), DOCS as usize, None) {
        Ok(hits) => {
            for hit in hits {
                let (text, meta) = expected
                    .get(&hit.id)
                    .unwrap_or_else(|| panic!("{context}: search returned unknown id {}", hit.id));
                assert_eq!(
                    &hit.text, text,
                    "{context}: search gave wrong text for id {}",
                    hit.id
                );
                assert_eq!(
                    &hit.metadata, meta,
                    "{context}: search gave wrong metadata for id {}",
                    hit.id
                );
            }
        }
        Err(e) => assert!(
            !matches!(e, CharmsError::Panic(_)),
            "{context}: search panicked: {e}"
        ),
    }
}

#[test]
fn every_byte_flip_and_truncation_is_safe_in_every_file() {
    let src = temp_dir("sweep-src");
    let expected = build(&src);
    let work = temp_dir("sweep-work");
    let mut cases = 0usize;

    for file in files_under(&src) {
        let rel = file.strip_prefix(&src).unwrap().to_path_buf();
        let original = fs::read(&file).unwrap();
        let len = original.len();
        // Visit every byte of small files, and a spread of offsets of large ones, to bound the run time.
        let step = (len / 2048).max(1);
        for offset in (0..len).step_by(step) {
            // Flip one byte.
            copy_dir(&src, &work);
            let mut damaged = original.clone();
            damaged[offset] ^= 0x5A;
            fs::write(work.join(&rel), &damaged).unwrap();
            check_after_damage(
                &work,
                &expected,
                &format!("flip {} @{offset}", rel.display()),
            );
            cases += 1;

            // Truncate the file at this offset (a torn write).
            copy_dir(&src, &work);
            fs::write(work.join(&rel), &original[..offset]).unwrap();
            check_after_damage(
                &work,
                &expected,
                &format!("truncate {} to {offset}", rel.display()),
            );
            cases += 1;
        }
    }
    eprintln!("corruption sweep: {cases} damaged copies checked");
    assert!(
        cases > 100,
        "the sweep should cover many cases, ran {cases}"
    );
    let _ = fs::remove_dir_all(&src);
    let _ = fs::remove_dir_all(&work);
}

#[test]
fn recall_against_exact_search_at_every_bit_width() {
    // Exact top-k by dot product of unit vectors (cosine similarity).
    const N: u64 = 1500;
    const DIMS: usize = 64;
    const K: usize = 10;
    const QUERIES: usize = 40;

    let mut rng = Lcg(42);
    let vectors: Vec<Vec<f32>> = (0..N).map(|_| rng.vector(DIMS)).collect();
    let queries: Vec<Vec<f32>> = (0..QUERIES).map(|_| rng.vector(DIMS)).collect();

    for bits in [2usize, 3, 4] {
        let dir = temp_dir(&format!("recall-{bits}"));
        let db = VectorDB::open(&dir).unwrap();
        let c = db.create_collection("docs", Some(DIMS), bits).unwrap();
        for (id, v) in vectors.iter().enumerate() {
            c.add(id as u64, v, "x", vec![]).unwrap();
        }

        let mut total = 0usize;
        let mut found = 0usize;
        for q in &queries {
            let mut exact: Vec<(f32, u64)> = vectors
                .iter()
                .enumerate()
                .map(|(id, v)| (v.iter().zip(q).map(|(a, b)| a * b).sum::<f32>(), id as u64))
                .collect();
            exact.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
            let truth: Vec<u64> = exact.iter().take(K).map(|(_, id)| *id).collect();

            let hits = c.search(q, K, None).unwrap();
            assert_eq!(hits.len(), K, "bits {bits}: expected {K} hits");
            total += K;
            found += hits.iter().filter(|h| truth.contains(&h.id)).count();
        }
        let recall = found as f64 / total as f64;
        eprintln!("recall@{K} at {bits} bits, {N} vectors of dim {DIMS}: {recall:.3}");
        // Quantization is lossy, so recall is below 1.0 by design. These floors catch a regression that breaks
        // ranking, not the normal loss from quantization.
        let floor = match bits {
            2 => 0.50,
            3 => 0.70,
            _ => 0.80,
        };
        assert!(
            recall >= floor,
            "bits {bits}: recall {recall:.3} is below {floor}"
        );
        drop(c);
        drop(db);
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn edge_inputs_are_refused_with_the_right_error_or_handled() {
    let dir = temp_dir("edges");
    let db = VectorDB::open(&dir).unwrap();
    let c = db.create_collection("docs", Some(DIM), 4).unwrap();

    // Empty collection: searching returns nothing, not an error.
    assert!(c.search(&vector_for(1), 5, None).unwrap().is_empty());

    c.add(1, &vector_for(1), "one", vec![]).unwrap();

    // top_k of zero is refused.
    assert!(matches!(
        c.search(&vector_for(1), 0, None),
        Err(CharmsError::InvalidArgument(_))
    ));

    // A query of the wrong length is refused.
    assert!(matches!(
        c.search(&[1.0, 0.0], 1, None),
        Err(CharmsError::DimensionMismatch { .. })
    ));

    // A NaN query is refused.
    let mut nan = vector_for(1);
    nan[0] = f32::NAN;
    assert!(c.search(&nan, 1, None).is_err());

    // An empty metadata field name is refused: a filter could never name it.
    assert!(matches!(
        c.add(
            2,
            &vector_for(2),
            "",
            vec![(String::new(), MetaValue::Integer(0))]
        ),
        Err(CharmsError::InvalidMetadata(_))
    ));
    assert!(c.get(2).unwrap().is_none());

    // Empty text is allowed and round-trips.
    c.add(2, &vector_for(2), "", vec![]).unwrap();
    assert_eq!(c.get(2).unwrap().unwrap().text, "");

    // A large text round-trips intact.
    let big = "é".repeat(200_000);
    c.add(3, &vector_for(3), &big, vec![]).unwrap();
    assert_eq!(c.get(3).unwrap().unwrap().text, big);

    // The largest id the core accepts is i64::MAX. Anything above it is refused.
    c.add(MAX_ID, &vector_for(4), "high", vec![]).unwrap();
    assert_eq!(c.get(MAX_ID).unwrap().unwrap().text, "high");
    assert!(matches!(
        c.add(MAX_ID + 1, &vector_for(4), "too big", vec![]),
        Err(CharmsError::InvalidArgument(_))
    ));

    // A delete followed by a re-add of the same id keeps only the new document.
    c.delete(1).unwrap();
    assert!(c.get(1).unwrap().is_none());
    c.add(1, &vector_for(5), "again", vec![]).unwrap();
    assert_eq!(c.get(1).unwrap().unwrap().text, "again");

    // Reopen: everything written is still there, and the re-added id is the new copy.
    drop(c);
    drop(db);
    let db = VectorDB::open(&dir).unwrap();
    let c = db.get_collection("docs").unwrap();
    assert_eq!(c.get(1).unwrap().unwrap().text, "again");
    assert_eq!(c.get(3).unwrap().unwrap().text, big);
    assert_eq!(c.count().unwrap(), 4);
    drop(c);
    drop(db);
    let _ = fs::remove_dir_all(&dir);
}

// ---- process-level checks: a real SIGKILL mid-write, and a second process trying to open a locked database ----

const CHILD_DIR_ENV: &str = "CHARMS_DEPTH_CHILD_DIR";
const CHILD_MODE_ENV: &str = "CHARMS_DEPTH_CHILD_MODE";

/// When this test binary is run as a child by a test below, it does the work and never returns to the harness.
/// Plain test runs do nothing here.
#[test]
fn child_writer_entry_point() {
    let Ok(dir) = std::env::var(CHILD_DIR_ENV) else {
        return;
    };
    let mode = std::env::var(CHILD_MODE_ENV).unwrap_or_default();
    use std::io::Write;
    let mut out = std::io::stdout();
    match mode.as_str() {
        "write" => {
            // Durable mode: each add is synced before it returns, so an id printed here must survive a crash.
            let db = VectorDB::open_with(&dir, charms_core::MetadataSync::Full).unwrap();
            let c = db.get_collection("docs").unwrap();
            let mut id = 0u64;
            loop {
                c.add(id, &vector_for(id), &format!("doc-{id}"), vec![])
                    .unwrap();
                writeln!(out, "acked {id}").unwrap();
                out.flush().unwrap();
                id += 1;
            }
        }
        "lock" => {
            let result = VectorDB::open(&dir);
            let code = match result {
                Ok(_) => "opened",
                Err(CharmsError::DatabaseLocked(_)) => "locked",
                Err(_) => "other",
            };
            writeln!(out, "result {code}").unwrap();
            out.flush().unwrap();
        }
        _ => {}
    }
}

fn spawn_child(dir: &Path, mode: &str) -> std::process::Child {
    std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "child_writer_entry_point",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_DIR_ENV, dir)
        .env(CHILD_MODE_ENV, mode)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap()
}

#[test]
fn a_sigkill_mid_write_loses_no_acknowledged_durable_write() {
    use std::io::{BufRead, BufReader};
    let dir = temp_dir("crash");
    {
        let db = VectorDB::open(&dir).unwrap();
        db.create_collection("docs", Some(DIM), 4).unwrap();
    }
    let mut child = spawn_child(&dir, "write");
    let reader = BufReader::new(child.stdout.take().unwrap());
    let mut acked = Vec::new();
    for line in reader.lines() {
        let line = line.unwrap();
        if let Some(id) = line.strip_prefix("acked ") {
            acked.push(id.parse::<u64>().unwrap());
        }
        // Kill while the writer is still going: after a few hundred acknowledged writes.
        if acked.len() >= 300 {
            break;
        }
    }
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(
        acked.len() >= 300,
        "the writer should have acknowledged 300 writes, got {}",
        acked.len()
    );

    let db = VectorDB::open(&dir).expect("the database must open after a crash");
    let c = db.get_collection("docs").unwrap();
    for id in &acked {
        let row = c
            .get(*id)
            .unwrap()
            .unwrap_or_else(|| panic!("acknowledged durable write {id} was lost"));
        assert_eq!(row.text, format!("doc-{id}"));
    }
    // The database must also accept new writes after the crash.
    c.add(10_000_000, &vector_for(1), "after-crash", vec![])
        .unwrap();
    assert_eq!(c.get(10_000_000).unwrap().unwrap().text, "after-crash");
    drop(c);
    drop(db);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_second_process_cannot_open_a_database_that_is_open() {
    use std::io::{BufRead, BufReader};
    let dir = temp_dir("lock");
    let db = VectorDB::open(&dir).unwrap();
    db.create_collection("docs", Some(DIM), 4).unwrap();

    let mut child = spawn_child(&dir, "lock");
    // The test harness prints its own text on the same line, so find the line that contains the result.
    let result = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .map(|l| l.unwrap())
        .find(|l| l.contains("result "))
        .expect("the child must report a result");
    child.wait().unwrap();
    let result = result[result.find("result ").unwrap()..].trim().to_string();
    assert_eq!(
        result, "result locked",
        "a second process must see the database as locked"
    );

    drop(db);
    let _ = fs::remove_dir_all(&dir);
}

/// Every file under a directory, with its bytes, so a test can prove nothing changed.
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    files_under(dir)
        .into_iter()
        .map(|p| {
            (
                p.strip_prefix(dir).unwrap().to_path_buf(),
                fs::read(&p).unwrap(),
            )
        })
        .collect()
}

/// Repair is checked on real damage at every byte of the document log. Repair is designed to refuse damage to
/// committed records, since it cannot tell which side is right. So for each damaged copy, repair must either:
/// - refuse with an error (never a panic), and leave every file byte-for-byte unchanged; or
/// - repair, leaving a database that opens, holds only exact documents, and accounts for every document it lost in
///   the repair report or the quarantine.
#[test]
fn repair_after_real_damage_refuses_cleanly_or_keeps_exact_data() {
    let src = temp_dir("repair-src");
    let expected = build(&src);
    let work = temp_dir("repair-work");
    let log = src.join("docs").join("docs.cdocs");
    let original = fs::read(&log).unwrap();

    let mut repaired = 0usize;
    let mut refused = 0usize;

    for offset in 0..original.len() {
        copy_dir(&src, &work);
        let mut damaged = original.clone();
        damaged[offset] ^= 0x5A;
        fs::write(work.join("docs").join("docs.cdocs"), &damaged).unwrap();
        let context = format!("repair after flip @{offset}");
        let before = snapshot(&work);

        match repair_collection(&work, "docs") {
            Err(e) => {
                assert!(
                    !matches!(e, CharmsError::Panic(_)),
                    "{context}: repair panicked: {e}"
                );
                assert_eq!(
                    before,
                    snapshot(&work),
                    "{context}: a refused repair changed a file"
                );
                refused += 1;
            }
            Ok(report) => {
                repaired += 1;
                let db = VectorDB::open(&work).unwrap_or_else(|e| {
                    panic!("{context}: database did not open after repair: {e}")
                });
                let c = db.get_collection("docs").unwrap();
                let ids: Vec<u64> = expected.keys().copied().collect();
                let rows = c.get_many(&ids).unwrap();
                let present: Vec<u64> = rows.iter().map(|row| row.id).collect();

                for row in &rows {
                    let (text, meta) = &expected[&row.id];
                    assert_eq!(&row.text, text, "{context}: wrong text for id {}", row.id);
                    assert_eq!(
                        &row.metadata, meta,
                        "{context}: wrong metadata for id {}",
                        row.id
                    );
                }

                let mut accounted: Vec<u64> = report.documents_removed.clone();
                if let Some(dir) = &report.quarantine {
                    let q = read_quarantine(dir)
                        .unwrap_or_else(|e| panic!("{context}: quarantine unreadable: {e}"));
                    accounted.extend(q.documents.iter().map(|d| d.id));
                }
                for id in expected.keys() {
                    if !present.contains(id) {
                        assert!(
                            accounted.contains(id),
                            "{context}: document {id} vanished without being reported or quarantined"
                        );
                    }
                }
            }
        }
    }

    eprintln!("repair sweep over the document log: {repaired} repaired, {refused} refused");
    assert!(
        refused > 0,
        "damage to committed records should be refused, and the sweep found none"
    );
    let _ = fs::remove_dir_all(&src);
    let _ = fs::remove_dir_all(&work);
}

/// Caller-side rerank: the core returns quantized scores, so a caller that keeps the original vectors can
/// over-fetch candidates and rescore them exactly. This measures how much of the 2-bit recall loss that recovers.
#[test]
fn caller_side_rerank_recovers_low_bit_recall() {
    const N: u64 = 1500;
    const DIMS: usize = 64;
    const K: usize = 10;
    const QUERIES: usize = 40;

    let mut rng = Lcg(42);
    let vectors: Vec<Vec<f32>> = (0..N).map(|_| rng.vector(DIMS)).collect();
    let queries: Vec<Vec<f32>> = (0..QUERIES).map(|_| rng.vector(DIMS)).collect();
    let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();

    for bits in [2usize, 4] {
        let dir = temp_dir(&format!("rerank-{bits}"));
        let db = VectorDB::open(&dir).unwrap();
        let c = db.create_collection("docs", Some(DIMS), bits).unwrap();
        for (id, v) in vectors.iter().enumerate() {
            c.add(id as u64, v, "x", vec![]).unwrap();
        }

        let recall_at = |factor: usize| {
            let mut found = 0usize;
            for q in &queries {
                let mut exact: Vec<(f32, u64)> = vectors
                    .iter()
                    .enumerate()
                    .map(|(id, v)| (dot(v, q), id as u64))
                    .collect();
                exact.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
                let truth: Vec<u64> = exact.iter().take(K).map(|(_, id)| *id).collect();

                let mut candidates = c.search(q, K * factor, None).unwrap();
                candidates.sort_by(|a, b| {
                    dot(&vectors[b.id as usize], q)
                        .partial_cmp(&dot(&vectors[a.id as usize], q))
                        .unwrap()
                });
                found += candidates
                    .iter()
                    .take(K)
                    .filter(|h| truth.contains(&h.id))
                    .count();
            }
            found as f64 / (K * QUERIES) as f64
        };

        let plain = recall_at(1);
        let r5 = recall_at(5);
        let r10 = recall_at(10);
        eprintln!("rerank recall@{K} at {bits} bits: plain {plain:.3}, x5 {r5:.3}, x10 {r10:.3}");
        // Measured: 2 bits 0.600 -> 0.965 (x5) and 0.993 (x10); 4 bits 0.897 -> 1.000 (x5). The floors leave a margin.
        let floor = if bits == 2 { 0.93 } else { 0.99 };
        assert!(
            r5 >= floor,
            "bits {bits}: rerank x5 recall {r5:.3} is below {floor}"
        );
        assert!(
            r10 >= r5 && r5 >= plain,
            "more over-fetch must not lower recall at {bits} bits"
        );
        drop(c);
        drop(db);
        let _ = fs::remove_dir_all(&dir);
    }
}

/// The filtered search must return exactly the top-k of the index's own ranking among the matching documents, at
/// every selectivity: common, rare, one match, and no match. This covers the over-fetch path and its fallback.
#[test]
fn filtered_search_is_exact_at_every_selectivity() {
    const N: u64 = 20_000;
    const DIMS: usize = 32;
    const K: usize = 10;

    let dir = temp_dir("filtered-exact");
    let db = VectorDB::open(&dir).unwrap();
    let c = db.create_collection("docs", Some(DIMS), 4).unwrap();
    let mut rng = Lcg(7);
    let records: Vec<charms_core::Record> = (0..N)
        .map(|id| charms_core::Record {
            id,
            vector: rng.vector(DIMS),
            text: format!("doc-{id}"),
            metadata: vec![
                ("bucket".to_string(), MetaValue::Integer((id % 100) as i64)),
                ("only".to_string(), MetaValue::Integer(i64::from(id == 42))),
            ],
        })
        .collect();
    for chunk in records.chunks(1000) {
        c.add_many(chunk).unwrap();
    }

    type Keep = Box<dyn Fn(u64) -> bool>;
    let cases: Vec<(&str, charms_core::Filter, Keep)> = vec![
        (
            "half the rows",
            charms_core::Filter::Lt {
                field: "bucket".into(),
                value: MetaValue::Integer(50),
            },
            Box::new(|id| id % 100 < 50),
        ),
        (
            "1% of rows",
            charms_core::Filter::Eq {
                field: "bucket".into(),
                value: MetaValue::Integer(7),
            },
            Box::new(|id| id % 100 == 7),
        ),
        (
            "one row",
            charms_core::Filter::Eq {
                field: "only".into(),
                value: MetaValue::Integer(1),
            },
            Box::new(|id| id == 42),
        ),
        (
            "no rows",
            charms_core::Filter::Eq {
                field: "bucket".into(),
                value: MetaValue::Integer(999),
            },
            Box::new(|_| false),
        ),
    ];
    let query_rng = &mut Lcg(99);
    for (label, filter, keep) in &cases {
        for _ in 0..20 {
            let q = query_rng.vector(DIMS);
            // The reference is the index's full ranking: every row, in score order, then the matching ones.
            let ranked = c.search(&q, N as usize, None).unwrap();
            let truth: Vec<u64> = ranked.iter().map(|h| h.id).filter(|id| keep(*id)).collect();
            let want: Vec<u64> = truth.iter().take(K).copied().collect();

            let (hits, matched) = c.search_counted(&q, K, Some(filter)).unwrap();
            assert_eq!(matched, truth.len(), "{label}: wrong match count");
            let got: Vec<u64> = hits.iter().map(|h| h.id).collect();
            assert_eq!(
                got, want,
                "{label}: filtered top-{K} differs from the index's ranking"
            );
        }
    }
    drop(c);
    drop(db);
    let _ = fs::remove_dir_all(&dir);
}
