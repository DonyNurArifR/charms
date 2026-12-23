"""The spells: each feature under the name of its charm. See docs/SPELLS.md.

Every spell is a thin wrapper. It does the same thing as the call it names, raises the same errors, and adds
no behaviour of its own.

    from charms import spells

    db = spells.protego("./data")                 # durable mode
    docs = db.create_collection("docs", dimension=3)
    docs.add(1, [1.0, 0.0, 0.0], "hello", {"tenant": "A"})
    hits = spells.accio(docs, [1.0, 0.0, 0.0], top_k=1, filter=spells.legilimens.tenant == "A")
    spells.obliviate(docs, 1)
    spells.aguamenti(db)                          # flush
"""

from __future__ import annotations

from collections.abc import Mapping
from typing import Any

from ._charms import Collection, VectorDB, field, repair_collection

__all__ = [
    "accio",
    "aguamenti",
    "episkey",
    "legilimens",
    "obliviate",
    "protego",
    "reparo",
]

# Legilimens: the metadata filter builder. `legilimens.tenant == "A"` reads what is inside each record.
legilimens = field


def accio(collection: Collection, vector: Any, top_k: int | None = 10, filter: Any = None, **equality: Any) -> list[Any]:
    """Vector search: summons the closest matches. Same as `collection.search`."""
    return collection.search(vector, top_k, filter, **equality)


def obliviate(collection: Collection, id: int) -> None:
    """Delete: makes one record forgotten. Same as `collection.delete`."""
    collection.delete(id)


def protego(path: str | None = None) -> VectorDB:
    """Durable mode: shields each write from loss. Same as `VectorDB(path, durable=True)`."""
    return VectorDB(path, durable=True)


def aguamenti(db: VectorDB) -> None:
    """Flush: washes the pending writes down to disk. Same as `db.flush()`."""
    db.flush()


def episkey(path: str | None = None) -> Mapping[str, int]:
    """Crash recovery on open: opens the database, heals it, and returns what was repaired.

    Opening already runs recovery. This opens the database, reads the report, and closes it again.
    Same as opening, then `recovery_report()`, then `close()`.
    """
    db = VectorDB(path)
    try:
        return db.recovery_report()
    finally:
        db.close()


def reparo(path: str, name: str) -> dict[str, Any]:
    """Repair: mends a collection that will not open, and keeps a quarantine copy first. Same as `repair_collection`."""
    return repair_collection(path, name)
