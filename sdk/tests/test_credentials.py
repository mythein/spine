from __future__ import annotations

import json
import os
import stat
import sys
from pathlib import Path

import pytest

from conftest import FIXTURE
from spine import CredentialStore, SpineError, StoredKey, default_credentials_path

DETAILS = {
    "org_details": {"id": "org-1", "name": "Example Lab"},
    "user_details": {"id": "user-1", "email": "ada@example.com"},
}


def record(key: str = "secret-1", name: str = "laptop") -> StoredKey:
    return StoredKey(key=key, name=name, note="a note", details=DETAILS)


def test_default_path_is_in_the_home_directory(isolated_home: Path) -> None:
    assert default_credentials_path() == isolated_home / ".spine" / "credentials.json"


def test_default_path_can_be_overridden(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    monkeypatch.setenv("SPINE_CREDENTIALS_FILE", str(tmp_path / "elsewhere.json"))
    assert default_credentials_path() == tmp_path / "elsewhere.json"
    assert CredentialStore().path == tmp_path / "elsewhere.json"
    monkeypatch.setenv("SPINE_CREDENTIALS_FILE", "")
    assert default_credentials_path().name == "credentials.json"


def test_a_missing_file_is_an_empty_store(credentials_path: Path) -> None:
    store = CredentialStore(credentials_path)
    assert store.default_key() is None
    assert store.default_key_id() is None
    assert store.get_key("anything") is None
    assert not credentials_path.exists()


def test_add_then_set_default_round_trips(credentials_path: Path) -> None:
    store = CredentialStore(credentials_path)
    store.add_key("k1", record())
    assert store.default_key() is None
    store.set_default("k1")
    assert store.default_key_id() == "k1"
    stored = store.default_key()
    assert stored == record()
    assert stored is not None
    assert stored.organization == "Example Lab"
    assert stored.email == "ada@example.com"


def test_the_written_document_has_the_documented_shape(credentials_path: Path) -> None:
    store = CredentialStore(credentials_path)
    store.add_key("k1", record())
    store.set_default("k1")
    raw = credentials_path.read_text()
    assert raw.endswith("}\n")
    assert json.loads(raw) == {
        "version": 1,
        "default": "k1",
        "keys": {
            "k1": {
                "type": "manual",
                "key": "secret-1",
                "name": "laptop",
                "note": "a note",
                "details": DETAILS,
            }
        },
    }


def test_set_default_requires_a_stored_key(credentials_path: Path) -> None:
    with pytest.raises(SpineError):
        CredentialStore(credentials_path).set_default("nope")


def test_deleting_the_default_clears_it_and_keeps_other_keys(credentials_path: Path) -> None:
    store = CredentialStore(credentials_path)
    store.add_key("k1", record("secret-1", "one"))
    store.add_key("k2", record("secret-2", "two"))
    store.set_default("k1")
    assert store.delete_key("k1") is True
    assert store.delete_key("k1") is False
    assert store.default_key() is None
    assert json.loads(credentials_path.read_text()) == {
        "version": 1,
        "keys": {"k2": record("secret-2", "two").to_dict()},
    }


def test_a_default_pointing_at_a_missing_key_counts_as_none(credentials_path: Path) -> None:
    credentials_path.parent.mkdir(parents=True)
    credentials_path.write_text(json.dumps({"version": 1, "default": "gone", "keys": {}}))
    store = CredentialStore(credentials_path)
    assert store.default_key() is None
    assert store.default_key_id() is None


def test_unknown_fields_survive_a_rewrite(credentials_path: Path) -> None:
    credentials_path.parent.mkdir(parents=True)
    credentials_path.write_text(
        json.dumps(
            {
                "version": 1,
                "future": {"a": 1},
                "keys": {"k1": {"type": "manual", "key": "s", "name": "n", "color": "blue"}},
            }
        )
    )
    store = CredentialStore(credentials_path)
    store.add_key("k2", record("secret-2", "two"))
    document = json.loads(credentials_path.read_text())
    assert document["future"] == {"a": 1}
    assert document["keys"]["k1"]["color"] == "blue"
    stored = store.get_key("k1")
    assert stored is not None and stored.extra == {"color": "blue"}


@pytest.mark.parametrize(
    "content",
    [
        "{not json",
        "[]",
        '{"version": 2, "keys": {}}',
        '{"version": "1", "keys": {}}',
        '{"version": 1, "keys": []}',
        '{"version": 1, "default": 5, "keys": {}}',
        '{"version": 1, "keys": {"k": {"type": "other", "key": "s", "name": "n"}}}',
        '{"version": 1, "keys": {"k": {"type": "manual", "name": "n"}}}',
        '{"version": 1, "keys": {"k": {"type": "manual", "key": "s", "name": "n", "details": {}}}}',
    ],
)
def test_an_invalid_file_is_refused_and_left_untouched(credentials_path: Path, content: str) -> None:
    credentials_path.parent.mkdir(parents=True)
    credentials_path.write_text(content)
    store = CredentialStore(credentials_path)
    with pytest.raises(SpineError, match="credentials"):
        store.default_key()
    with pytest.raises(SpineError):
        store.add_key("k1", record())
    assert credentials_path.read_text() == content


def test_an_invalid_record_is_not_written(credentials_path: Path) -> None:
    store = CredentialStore(credentials_path)
    with pytest.raises(ValueError):
        store.add_key("k1", StoredKey(key="s", name="n", type="other"))
    assert not credentials_path.exists()


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX file modes")
def test_directory_and_file_are_private_to_the_owner(credentials_path: Path) -> None:
    previous = os.umask(0o022)
    try:
        CredentialStore(credentials_path).add_key("k1", record())
    finally:
        os.umask(previous)
    assert stat.S_IMODE(credentials_path.parent.stat().st_mode) == 0o700
    assert stat.S_IMODE(credentials_path.stat().st_mode) == 0o600


def test_no_temporary_file_is_left_behind(credentials_path: Path) -> None:
    store = CredentialStore(credentials_path)
    store.add_key("k1", record())
    store.add_key("k2", record("secret-2", "desk"))
    assert [entry.name for entry in credentials_path.parent.iterdir()] == ["credentials.json"]


def test_the_shared_fixture_parses() -> None:
    # The command-line tool's tests read this same file.
    store = CredentialStore(FIXTURE)
    assert store.default_key_id() == "5f0c1b1e-0000-4000-8000-000000000001"
    default = store.default_key()
    assert default is not None
    assert default.type == "manual"
    assert default.key == "fixture-key-not-a-real-secret"
    assert default.name == "spine-cli-fixture"
    assert default.organization == "Example Lab"
    assert default.email == "ada@example.com"
    legacy = store.get_key("5f0c1b1e-0000-4000-8000-000000000002")
    assert legacy is not None
    assert legacy.details is None and legacy.note is None
