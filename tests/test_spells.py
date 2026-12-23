"""Each spell does the same thing as the call it names. See docs/SPELLS.md."""

import charms
from charms import spells

V = [1.0, 0.0, 0.0]


def _filled(db_path):
    db = charms.VectorDB(str(db_path))
    docs = db.create_collection("docs", dimension=3)
    docs.add(1, V, "one", {"tenant": "A"})
    docs.add(2, [0.0, 1.0, 0.0], "two", {"tenant": "B"})
    return db, docs


def test_the_spells_are_exported_from_the_package():
    assert charms.spells is spells
    assert set(spells.__all__) == {"accio", "aguamenti", "episkey", "legilimens", "obliviate", "protego", "reparo"}


def test_accio_returns_what_search_returns(tmp_path):
    db, docs = _filled(tmp_path / "db")
    f = charms.field
    assert [h["id"] for h in spells.accio(docs, V, top_k=2)] == [h["id"] for h in docs.search(V, top_k=2)]
    assert [h["id"] for h in spells.accio(docs, V, top_k=5, filter=f.tenant == "B")] == [
        h["id"] for h in docs.search(V, top_k=5, filter=f.tenant == "B")
    ]
    assert [h["id"] for h in spells.accio(docs, V, top_k=5, tenant="A")] == [
        h["id"] for h in docs.search(V, top_k=5, tenant="A")
    ]
    db.close()


def test_legilimens_is_the_filter_builder():
    assert spells.legilimens is charms.field


def test_obliviate_deletes_one_record(tmp_path):
    db, docs = _filled(tmp_path / "db")
    assert docs.count() == 2
    spells.obliviate(docs, 1)
    assert docs.count() == 1
    assert docs.get(1) is None
    assert docs.get(2) is not None
    db.close()


def test_protego_opens_a_durable_database_that_keeps_its_data(tmp_path):
    db = spells.protego(str(tmp_path / "db"))
    assert isinstance(db, charms.VectorDB)
    docs = db.create_collection("docs", dimension=3)
    docs.add(1, V, "kept", {"tenant": "A"})
    db.close()
    reopened = charms.VectorDB(str(tmp_path / "db"))
    assert reopened.get_collection("docs").get(1)["text"] == "kept"
    reopened.close()


def test_aguamenti_flushes_so_a_reopen_sees_the_write(tmp_path):
    db, _docs = _filled(tmp_path / "db")
    spells.aguamenti(db)
    db.close()
    reopened = charms.VectorDB(str(tmp_path / "db"))
    assert reopened.get_collection("docs").count() == 2
    reopened.close()


def test_episkey_returns_the_recovery_report_and_releases_the_database(tmp_path):
    db, _ = _filled(tmp_path / "db")
    db.flush()
    db.close()
    report = spells.episkey(str(tmp_path / "db"))
    assert set(report) == set(charms.VectorDB(str(tmp_path / "db")).recovery_report())
    # The database was closed again, so it can be opened right away.
    reopened = charms.VectorDB(str(tmp_path / "db"))
    assert reopened.get_collection("docs").count() == 2
    reopened.close()


def test_reparo_on_a_healthy_collection_changes_nothing(tmp_path):
    db, _docs = _filled(tmp_path / "db")
    db.flush()
    db.close()
    result = spells.reparo(str(tmp_path / "db"), "docs")
    assert result["documents_removed"] == []
    assert result["vectors_removed"] == []
    assert result["quarantine"] is None
