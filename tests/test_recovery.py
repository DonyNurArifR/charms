"""Fail-closed recovery, checked from Python.

A refused open must leave the directory as it was. The lock file `LOCK` is created before the checks run,
so the snapshots below leave it out. Every other file is compared by name, size and SHA-256.
"""

import hashlib
import os
import shutil

import charms
import pytest
from charms import VectorDB


def snapshot(root):
    """Every file under `root` except LOCK, as {relative path: (size, sha256)}."""
    out = {}
    for dirpath, _, names in os.walk(root):
        for name in names:
            if name == "LOCK":
                continue
            full = os.path.join(dirpath, name)
            with open(full, "rb") as fh:
                data = fh.read()
            out[os.path.relpath(full, root)] = (len(data), hashlib.sha256(data).hexdigest())
    return out


def build_two_collections(path):
    """Two collections, flushed, with `a` holding one document when `a.charms` is copied aside."""
    db = VectorDB(str(path))
    a = db.create_collection("a", dimension=3)
    b = db.create_collection("b", dimension=3)
    a.add(1, [1.0, 0.0, 0.0], "first", {"tenant": "A"})
    b.add(10, [0.0, 1.0, 0.0], "other", {"tenant": "B"})
    db.flush()
    return db, a, b


def test_refused_open_leaves_directory_byte_identical(tmp_path):
    root = tmp_path / "db"
    db, a, _ = build_two_collections(root)
    earlier_vectors = tmp_path / "a_one_vector.charms"
    shutil.copy(root / "vectors" / "a.charms", earlier_vectors)  # a parseable copy from before the second add
    a.add(2, [0.0, 0.0, 1.0], "second", {"tenant": "B"})
    db.flush()
    db.close()
    # Damage: restore the earlier vector file. It parses, but it holds fewer vectors than the last sync recorded.
    shutil.copy(earlier_vectors, root / "vectors" / "a.charms")
    before = snapshot(root)

    for _ in range(3):
        with pytest.raises(charms.RecoveryError, match='collection "a"'):
            VectorDB(str(root))
        assert snapshot(root) == before, "a refused open changed a file"


def test_refused_open_raises_the_same_error_each_time(tmp_path):
    root = tmp_path / "db"
    db, a, _ = build_two_collections(root)
    earlier_vectors = tmp_path / "a_one_vector.charms"
    shutil.copy(root / "vectors" / "a.charms", earlier_vectors)
    a.add(2, [0.0, 0.0, 1.0], "second", {"tenant": "B"})
    db.flush()
    db.close()
    shutil.copy(earlier_vectors, root / "vectors" / "a.charms")

    messages = []
    for _ in range(3):
        with pytest.raises(charms.RecoveryError) as info:
            VectorDB(str(root))
        messages.append(str(info.value))
    assert len(set(messages)) == 1, messages


def test_undamaged_database_with_the_same_steps_opens(tmp_path):
    """Control for the damage test: the same steps without the restore must open."""
    root = tmp_path / "db"
    db, a, _ = build_two_collections(root)
    a.add(2, [0.0, 0.0, 1.0], "second", {"tenant": "B"})
    db.flush()
    db.close()
    with VectorDB(str(root)) as reopened:
        assert reopened.get_collection("a").count() == 2


def test_uncommitted_tail_is_removed_and_documents_survive(tmp_path):
    root = tmp_path / "db"
    db, _a, _b = build_two_collections(root)
    db.close()
    # An interrupted write: bytes after the last sync that do not form a complete record.
    with open(root / "docs" / "a.charms", "ab") as fh:
        fh.write(bytes(range(40)))

    with VectorDB(str(root)) as reopened:
        ca = reopened.get_collection("a")
        assert ca.count() == 1
        assert ca.get(1)["text"] == "first"
        assert ca.get(1)["metadata"] == {"tenant": "A"}
        hits = ca.search([1.0, 0.0, 0.0], top_k=5)
        assert [h["id"] for h in hits] == [1]
        assert reopened.get_collection("b").count() == 1


def test_rebuild_on_healthy_collection_reports_no_removals(tmp_path):
    root = tmp_path / "db"
    db, a, _ = build_two_collections(root)
    report = db.rebuild("a")
    assert report == {"orphaned_rows_removed": 0, "orphaned_vectors_removed": 0}
    hits = a.search([1.0, 0.0, 0.0], top_k=5)
    assert [h["id"] for h in hits] == [1]
    assert a.get(1)["text"] == "first"
    db.close()


@pytest.mark.xfail(
    strict=True,
    reason="rebuild() checks the in-memory collection, so a file changed outside Charms while the handle is open "
    "is not seen: rebuild returns zero removals instead of refusing. Owner decision on the expected behaviour.",
)
def test_rebuild_on_damaged_collection_refuses_and_leaves_files(tmp_path):
    root = tmp_path / "db"
    db, _a, _ = build_two_collections(root)
    before = snapshot(root)
    # Damage the vector file while the handle is open (outside Charms).
    os.remove(root / "vectors" / "a.charms")
    damaged = snapshot(root)
    with pytest.raises(charms.CharmsError):
        db.rebuild("a")
    assert snapshot(root) == damaged != before
    db.close()


def test_unreadable_catalog_refuses_open_and_changes_nothing(tmp_path):
    root = tmp_path / "db"
    db, _, _ = build_two_collections(root)
    db.close()
    with open(root / "catalog.json", "w", encoding="utf-8") as fh:
        fh.write("{ not json")
    before = snapshot(root)

    with pytest.raises(charms.RecoveryError, match="catalog is unreadable"):
        VectorDB(str(root))
    assert snapshot(root) == before


def test_repair_from_python_quarantines_then_opens(tmp_path):
    """M1: the repair is reachable from Python. It quarantines the document the index lost, then the database opens."""
    root = tmp_path / "db"
    db, a, _ = build_two_collections(root)
    earlier_vectors = tmp_path / "a_one_vector.charms"
    shutil.copy(root / "vectors" / "a.charms", earlier_vectors)
    a.add(2, [0.0, 0.0, 1.0], "second", {"tenant": "B", "rank": 7})
    db.flush()
    db.close()
    shutil.copy(earlier_vectors, root / "vectors" / "a.charms")
    with pytest.raises(charms.RecoveryError):
        VectorDB(str(root))

    report = charms.repair_collection(str(root), "a")

    assert report["collection"] == "a"
    assert report["documents_removed"] == [2]
    assert report["quarantine"] is not None
    quarantine = charms.read_quarantine(report["quarantine"])
    assert quarantine["collection"] == "a"
    assert [d["id"] for d in quarantine["documents"]] == [2]
    doc = quarantine["documents"][0]
    assert doc["text"] == "second"
    assert doc["metadata"] == {"tenant": "B", "rank": 7}
    with VectorDB(str(root)) as reopened:
        assert reopened.get_collection("a").count() == 1


def test_repair_with_nothing_to_do_writes_no_quarantine(tmp_path):
    root = tmp_path / "db"
    db, _, _ = build_two_collections(root)
    db.close()
    before = snapshot(root)

    report = charms.repair_collection(str(root), "a")

    assert report["documents_removed"] == []
    assert report["vectors_removed"] == []
    assert report["quarantine"] is None
    assert snapshot(root) == before
