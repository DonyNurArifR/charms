"""Charms: an embedded vector database with typed metadata filtering.

    from charms import VectorDB, field as f

    db = VectorDB("./data")
    docs = db.create_collection("docs", dimension=3)
    docs.add(id=1, vector=[1.0, 0.0, 0.0], text="hello", metadata={"tenant": "A"})
    docs.search([1.0, 0.0, 0.0], top_k=1, filter=f.tenant == "A")
"""

from . import spells
from ._charms import (
    CharmsError,
    Collection,
    CollectionAlreadyExistsError,
    CollectionClosedError,
    CollectionNotFoundError,
    DatabaseLockedError,
    DimensionMismatchError,
    DuplicateIdError,
    InvalidArgumentError,
    InvalidCollectionNameError,
    InvalidFilterError,
    InvalidMetadataError,
    InvalidVectorError,
    MetadataStoreError,
    PersistenceError,
    RecoveryError,
    VectorDB,
    VectorNotFoundError,
    VectorStoreError,
    field,
    read_quarantine,
    repair_collection,
)

__all__ = [
    "CharmsError",
    "Collection",
    "CollectionAlreadyExistsError",
    "CollectionClosedError",
    "CollectionNotFoundError",
    "DatabaseLockedError",
    "DimensionMismatchError",
    "DuplicateIdError",
    "InvalidArgumentError",
    "InvalidCollectionNameError",
    "InvalidFilterError",
    "InvalidMetadataError",
    "InvalidVectorError",
    "MetadataStoreError",
    "PersistenceError",
    "RecoveryError",
    "VectorDB",
    "VectorNotFoundError",
    "VectorStoreError",
    "field",
    "read_quarantine",
    "repair_collection",
    "spells",
]

__version__ = "1.6.0"
