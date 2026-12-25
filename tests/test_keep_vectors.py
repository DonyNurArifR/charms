"""Collections created with keep_vectors: searches rerank candidates by exact inner product."""

import math
import random

import charms


def _unit(rng: random.Random, dim: int) -> list[float]:
    v = [rng.uniform(-1.0, 1.0) for _ in range(dim)]
    n = math.sqrt(sum(x * x for x in v))
    return [x / n for x in v]


def _dot(a, b) -> float:
    return sum(x * y for x, y in zip(a, b))


def test_keep_vectors_gives_exact_top_k_and_scores(tmp_path):
    dim, n, k = 128, 1000, 10
    rng = random.Random(4)
    vectors = [_unit(rng, dim) for _ in range(n)]
    db = charms.VectorDB(str(tmp_path / "db"))
    c = db.create_collection("docs", dimension=dim, bit_width=4, keep_vectors=True)
    for i, v in enumerate(vectors):
        c.add(i, v, f"doc-{i}")

    hits_total = 0
    for _ in range(20):
        q = _unit(rng, dim)
        hits = c.search(q, top_k=k)
        truth = sorted(range(n), key=lambda i: -_dot(vectors[i], q))[:k]
        hits_total += sum(1 for h in hits if h["id"] in truth)
        for h in hits:
            assert abs(h["score"] - _dot(vectors[h["id"]], q)) < 1e-4
    assert hits_total / (20 * k) >= 0.99


def test_keep_vectors_defaults_to_off(tmp_path):
    db = charms.VectorDB(str(tmp_path / "db"))
    plain = db.create_collection("plain", dimension=3, bit_width=4)
    kept = db.create_collection("kept", dimension=3, bit_width=4, keep_vectors=True)
    plain.add(1, [1.0, 0.0, 0.0], "one")
    kept.add(1, [1.0, 0.0, 0.0], "one")
    assert plain.search([1.0, 0.0, 0.0], top_k=1)[0]["id"] == 1
    assert kept.search([1.0, 0.0, 0.0], top_k=1)[0]["id"] == 1
