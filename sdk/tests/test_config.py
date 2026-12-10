from __future__ import annotations

import pytest

from spine import DEFAULT_BASE_URL, resolve_base_url


def test_default_base_url() -> None:
    assert resolve_base_url() == "https://api.mythein.com" == DEFAULT_BASE_URL


def test_environment_overrides_the_default(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("SPINE_BASE_URL", "http://127.0.0.1:8787/")
    assert resolve_base_url() == "http://127.0.0.1:8787"


def test_argument_overrides_the_environment(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("SPINE_BASE_URL", "http://127.0.0.1:8787")
    assert resolve_base_url("https://staging.example/api//") == "https://staging.example/api"


@pytest.mark.parametrize("empty", ["", "   "])
def test_empty_values_count_as_unset(monkeypatch: pytest.MonkeyPatch, empty: str) -> None:
    monkeypatch.setenv("SPINE_BASE_URL", empty)
    assert resolve_base_url(empty) == DEFAULT_BASE_URL
