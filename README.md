# Charms

Embedded, lightweight, high-performance vector database for Python — a Rust
core built on [TurboVec](https://github.com/RyanCodrai/turbovec) for vector
search and a document log with in-memory indexes for metadata filtering.

**Status: 1.8.1 is the latest release on GitHub. PyPI (`pip install charms-db`) carries 1.8.0 until the 1.8.1 publish is approved.** The core, Python API, persistence and
crash recovery are implemented and tested. At 1M rows, filtered search takes
0.3 to 3.0 ms against 0.4 ms unfiltered, depending on the filter. The design
spec makes the filter path a pass/fail gate but sets no numeric threshold, so
this is measured, not yet judged. See [Project Status](#project-status).

## Why Charms

- **Embedded, serverless** — no Docker, no external service, just a Python import.
- **Fast and light** — TurboVec's quantized vector index stores 4 bits per
  dimension by default, about 8x less than raw float32. For 768-dimensional
  vectors that is 384 bytes instead of 3,072 (~31GB → ~4GB at 10M vectors).
  `bit_width` can be 2, 3 or 4; 2 bits is about 16x and 3 bits about 10.7x.
  These ratios count the packed vectors only, not per-vector overhead.
  SIMD-accelerated search.
- **Correct metadata filtering** — filters resolve to an exact candidate-ID
  set *before* vector search runs, not a post-hoc pass over results. A
  tenant-scoped filter can't leak results from another tenant.
- **Rust core, Python API** — the performance-critical path is Rust; Python
  stays the ergonomic surface.

## Architecture

```
Python
  |
  v
Charms (Rust, PyO3)
  |
  +----------------------+
  |                       |
  v                       v
TurboVec          doc log + indexes
vectors / ANN          metadata / SQL
```

Charms doesn't reimplement a vector index or a SQL engine — it's a thin
integration layer over two purpose-built Rust crates, plus the coordination
logic (ID mapping, consistency, query planning) needed to make them behave
like one database.

## Usage

Install the released package (import name `charms`):

```sh
pip install charms-db
```

Or build the extension from a checkout (needed on macOS until a macOS wheel is published, and requires a Rust toolchain):

```sh
python -m venv .venv && . .venv/bin/activate
pip install maturin pytest numpy
maturin develop --release
```

```python
from charms import VectorDB, field as f

with VectorDB("./my_vectors") as db:
    docs = db.create_collection("documents", dimension=3)

    docs.add(id=1, vector=[1.0, 0.0, 0.0], text="Hello world",
             metadata={"tenant": "A", "category": "faq", "price": 150.0})

    docs.search([1.0, 0.0, 0.0], top_k=5, tenant="A")                  # keyword equality
    docs.search([1.0, 0.0, 0.0], top_k=5,
                filter=(f.price >= 100) & ((f.category == "faq") | (f.category == "product")))
```

- `dimension` is optional. Omit it and Charms takes it from the first `add()`.
- Dimensions that are not multiples of 8 are accepted. Charms pads them internally, and scores are unchanged.
- Every comparison in a `filter=` expression must be parenthesized when combined with `&`, `|`, `~`.

Full reference: [docs/API.md](docs/API.md). Filter semantics: [docs/FILTERING.md](docs/FILTERING.md).
Durability and recovery: [docs/STORAGE.md](docs/STORAGE.md). Design: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).
Measurements: [docs/BENCHMARKS.md](docs/BENCHMARKS.md).

## Project Status

Implemented and tested (Rust: 58 unit and 27 integration tests, including a reference-checked three-valued filter
oracle, a model-based test with reopens, a random-filter fuzz test, a concurrent read/write test, and a test that cuts
or flips every byte of the last log record; Python: 84 tests, including repeated `kill -9` crash cycles):

- Collections, add, add_many (atomic), delete, delete_many (atomic), get, search, with the query planner and stale-ID handling.
- Typed metadata, the full filter operator set, NULL and type rules, tenant isolation.
- A Charms-owned document log with in-memory indexes; torn-tail and corruption handling; reconciliation on open.
- Process locking, `flush()`, `durable=True`, and a poisoning rule for collections that cannot be made consistent.
- `bit_width` and `calibrate()`.
- Python bindings with a complete exception hierarchy, GIL release, numpy input, and a panic guard.
- Agent tools: `describe` (fields, values and counts), `find_values`, `retrieve` with a JSON `where`
  filter that suggests field names and explains empty results, and `tool_spec` for tool-calling models.
  See docs/API.md, "Agent tools".

Measured on the reference machine at 1M rows, dim 384 (docs/BENCHMARKS.md):

- Ingest with `add_many`: 0.011 ms per row. One row at a time: 0.014 ms.
- Unfiltered search: 0.4 ms. Reopened unfiltered search: 0.4 ms. Open (log replay and index load): 0.44 s.
- Selective filter (0.1%): 0.3 ms. Filter on 10% of rows: 2.9 ms. Compound filter (~4%): 3.8 ms.
- Peak memory at this size: 415 MB (4-bit vectors, about 192 MB of it).

Not done:

- **CI** runs on GitHub Actions on Ubuntu and Windows. Linux runs the formatter, clippy, the minimum-version check on
  Rust 1.89, the tests on stable, a dependency audit and license check, and the Python tests on the built wheel.
  Windows runs the Rust and Python tests. The Node.js and browser packages are built and tested on Ubuntu. macOS is not
  in CI or in the release builds. Each release builds three wheels (Linux x86_64 and aarch64, Windows x86_64) and an
  sdist. macOS users build from the sdist.
- **Power-loss behavior** is tested at the process level (`kill -9`) and at the byte level (every cut point in a torn
  record). Real power-loss testing on hardware is not done.
- **Compound filters** cost about 10x an unfiltered search at 1M rows. Most of that is TurboVec's allowlist search, not
  Charms's (docs/BENCHMARKS.md).
- **Open time** grows with the log: 0.45 s at 1M rows. There is no persisted index yet (docs/BENCHMARKS.md, known gaps).
- **Agent tools** depend on the model. With local models, filters are sometimes sent as text (Charms decodes them) or
  drop conditions. Accuracy against hosted models is not measured (docs/API.md, Agent tools).

## The spells

Each feature is named after a spell from the books, and each spell is also a function in `charms.spells`. Each one is a thin wrapper over the call it names.

| Spell | Function | Does |
|---|---|---|
| Accio | `spells.accio(collection, vector, ...)` | vector search |
| Legilimens | `spells.legilimens` | the metadata filter builder (same as `field`) |
| Obliviate | `spells.obliviate(collection, id)` | delete one record |
| Protego | `spells.protego(path)` | open in durable mode |
| Aguamenti | `spells.aguamenti(db)` | flush pending writes |
| Reparo | `spells.reparo(path, name)` | repair a collection, with a quarantine copy |
| Episkey | `spells.episkey(path)` | open, return the recovery report, close |

The full guide is in [docs/SPELLS.md](docs/SPELLS.md).

```python
import tempfile
from charms import spells

path = tempfile.mkdtemp()
db = spells.protego(path)                       # durable mode
docs = db.create_collection("docs", dimension=3)
docs.add(1, [1.0, 0.0, 0.0], "hello", {"tenant": "A"})
docs.add(2, [0.0, 1.0, 0.0], "bye", {"tenant": "B"})
hits = spells.accio(docs, [1.0, 0.0, 0.0], top_k=1, filter=spells.legilimens.tenant == "A")
print([h["id"] for h in hits])                  # [1]
spells.obliviate(docs, 1)                       # delete
spells.aguamenti(db)                            # flush
db.close()
print(spells.episkey(path))                     # recovery report; closes the database
print(spells.reparo(path, "docs")["quarantine"])  # nothing to repair: None
```

## Contributing

See [docs/CONTRIBUTING.md](docs/CONTRIBUTING.md).

## License

Charms is dual-licensed under the MIT license
([LICENSE-MIT](LICENSE-MIT)) and the Apache License, Version 2.0
([LICENSE-APACHE](LICENSE-APACHE)). Anyone using Charms may choose to comply
with either one.

Charms's compiled distribution statically links [TurboVec](https://github.com/RyanCodrai/turbovec)
(MIT). Its license text, and the license texts of every other shipped crate, are
reproduced in [THIRD_PARTY_NOTICES](THIRD_PARTY_NOTICES), as required by their terms. Charms is not affiliated
with any of these projects.
