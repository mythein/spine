from __future__ import annotations

from pathlib import Path

import pytest

from spine import (
    CredentialStore,
    SpineError,
    StoredKey,
    get_api_key,
    has_credentials,
    resolve_api_key,
)


@pytest.fixture
def stored_key(credentials_path: Path) -> str:
    store = CredentialStore(credentials_path)
    store.add_key("k1", StoredKey(key="stored-key", name="laptop"))
    store.set_default("k1")
    return "stored-key"


def test_nothing_configured() -> None:
    assert get_api_key() is None
    assert has_credentials() is False
    with pytest.raises(SpineError, match="spine auth login"):
        resolve_api_key()


def test_the_stored_default_is_used(stored_key: str) -> None:
    assert resolve_api_key() == stored_key
    assert get_api_key() == stored_key
    assert has_credentials() is True


def test_the_environment_takes_precedence_over_the_stored_key(
    stored_key: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("SPINE_API_KEY", " key-from-the-environment\n")
    assert resolve_api_key() == "key-from-the-environment"
    assert get_api_key() == "key-from-the-environment"


def test_an_explicit_key_takes_precedence_over_everything(
    stored_key: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("SPINE_API_KEY", "key-from-the-environment")
    assert resolve_api_key("explicit-key") == "explicit-key"


@pytest.mark.parametrize("empty", ["", "  "])
def test_empty_values_count_as_unset(
    stored_key: str, monkeypatch: pytest.MonkeyPatch, empty: str
) -> None:
    monkeypatch.setenv("SPINE_API_KEY", empty)
    assert resolve_api_key(empty) == stored_key


def test_the_environment_key_needs_no_file(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("SPINE_API_KEY", "key-from-the-environment")
    assert has_credentials() is True


def test_a_stored_key_without_a_default_is_not_used(credentials_path: Path) -> None:
    CredentialStore(credentials_path).add_key("k1", StoredKey(key="stored-key", name="laptop"))
    assert has_credentials() is False


def test_an_explicit_credentials_path(tmp_path: Path) -> None:
    path = tmp_path / "other.json"
    store = CredentialStore(path)
    store.add_key("k1", StoredKey(key="other-key", name="other"))
    store.set_default("k1")
    assert resolve_api_key(credentials_path=path) == "other-key"
    assert has_credentials() is False


def test_an_unreadable_file_raises_in_resolve_and_counts_as_none_elsewhere(
    credentials_path: Path,
) -> None:
    credentials_path.parent.mkdir(parents=True)
    credentials_path.write_text("{broken")
    with pytest.raises(SpineError, match="not valid"):
        resolve_api_key()
    assert get_api_key() is None
    assert has_credentials() is False
