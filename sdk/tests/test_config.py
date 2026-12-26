from __future__ import annotations

import pytest

from spine import DEFAULT_BASE_URL, resolve_base_url
from spine.experiences import contains_forbidden


def test_default_base_url() -> None:
    assert resolve_base_url() == "https://api.cerebellar.si" == DEFAULT_BASE_URL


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


def test_the_address_from_before_the_rename_is_used_as_set(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("SPINE_BASE_URL", "https://api.mythein.com")
    assert resolve_base_url() == "https://api.mythein.com"


@pytest.mark.parametrize(
    "internal", ["mythein_agent", "the Mythein agent stopped", "mythein-agent", "training_spine_engine"]
)
def test_internal_names_stay_hidden(internal: str) -> None:
    assert contains_forbidden(internal)


@pytest.mark.parametrize(
    "public", ["Cerebellar", "Spine by Cerebellar", "Cerebellar Superintelligence", "Cerebellar agent"]
)
def test_the_public_name_is_shown(public: str) -> None:
    assert not contains_forbidden(public)
