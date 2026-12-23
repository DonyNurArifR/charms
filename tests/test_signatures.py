"""The runtime signatures show the real defaults, and the stub declares the same ones.

`search(top_k=None)` and `create_collection(bit_width=None)` parse `None` as "use the default", so
an explicit `None` must keep working. The text signature shows 10 and 4, the values a caller gets.
"""

import ast
import inspect
import pathlib

import charms
import pytest
from charms import InvalidArgumentError, VectorDB

STUB = pathlib.Path(__file__).resolve().parent.parent / "python" / "charms" / "_charms.pyi"


def _search_defaults():
    return inspect.signature(charms._charms.Collection.search).parameters


def _create_defaults():
    return inspect.signature(charms._charms.VectorDB.create_collection).parameters


def test_search_top_k_default_is_10():
    assert _search_defaults()["top_k"].default == 10


def test_create_collection_bit_width_default_is_4():
    assert _create_defaults()["bit_width"].default == 4


def test_create_collection_dimension_default_is_none():
    assert _create_defaults()["dimension"].default is None


@pytest.fixture
def collection(tmp_path):
    with VectorDB(str(tmp_path / "db")) as db:
        c = db.create_collection("c", dimension=3)
        for i in range(15):
            c.add(i, [1.0 + i * 0.01, 0.5, 0.25], f"t{i}")
        yield c


def test_search_without_top_k_returns_10(collection):
    assert len(collection.search([1.0, 0.5, 0.25])) == 10


def test_search_explicit_none_means_default_10(collection):
    assert len(collection.search([1.0, 0.5, 0.25], top_k=None)) == 10


def test_search_explicit_value_is_used(collection):
    assert len(collection.search([1.0, 0.5, 0.25], top_k=3)) == 3


def test_search_top_k_zero_is_rejected(collection):
    with pytest.raises(InvalidArgumentError):
        collection.search([1.0, 0.5, 0.25], top_k=0)


def test_create_collection_without_bit_width_is_4(tmp_path):
    with VectorDB(str(tmp_path / "db")) as db:
        assert db.create_collection("a", dimension=3).bit_width == 4


def test_create_collection_explicit_none_bit_width_is_4(tmp_path):
    with VectorDB(str(tmp_path / "db")) as db:
        assert db.create_collection("a", dimension=3, bit_width=None).bit_width == 4


@pytest.mark.parametrize("bits", [2, 3, 4])
def test_create_collection_explicit_bit_width(tmp_path, bits):
    with VectorDB(str(tmp_path / "db")) as db:
        assert db.create_collection("a", dimension=3, bit_width=bits).bit_width == bits


def test_create_collection_invalid_bit_width_is_rejected(tmp_path):
    with VectorDB(str(tmp_path / "db")) as db, pytest.raises(InvalidArgumentError):
        db.create_collection("a", dimension=3, bit_width=5)


def _stub_defaults(class_name, method_name):
    tree = ast.parse(STUB.read_text(encoding="utf-8"))
    for node in tree.body:
        if isinstance(node, ast.ClassDef) and node.name == class_name:
            for item in node.body:
                if isinstance(item, ast.FunctionDef) and item.name == method_name:
                    out = {}
                    args = item.args.args
                    for arg, default in zip(args[len(args) - len(item.args.defaults):], item.args.defaults):
                        out[arg.arg] = ast.literal_eval(default)
                    for arg, default in zip(item.args.kwonlyargs, item.args.kw_defaults):
                        if default is not None:
                            out[arg.arg] = ast.literal_eval(default)
                    return out
    raise AssertionError(f"{class_name}.{method_name} not found in stub")


@pytest.mark.skipif(not STUB.exists(), reason="stub is not in this checkout")
@pytest.mark.parametrize(
    ("class_name", "method_name", "runtime", "names"),
    [
        ("Collection", "search", _search_defaults, ["top_k"]),
        ("VectorDB", "create_collection", _create_defaults, ["dimension", "bit_width"]),
    ],
)
def test_stub_defaults_match_runtime(class_name, method_name, runtime, names):
    stub = _stub_defaults(class_name, method_name)
    params = runtime()
    for name in names:
        assert stub[name] == params[name].default, (
            f"{class_name}.{method_name}({name}): stub default {stub[name]!r} "
            f"!= runtime default {params[name].default!r}"
        )
