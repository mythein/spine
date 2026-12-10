"""Keep every test away from the developer's own Spine setup."""

from __future__ import annotations

from pathlib import Path

import pytest

SPINE_VARIABLES = (
    "SPINE_API_KEY",
    "SPINE_BASE_URL",
    "SPINE_CONSOLE_URL",
    "SPINE_CREDENTIALS_FILE",
)

REPOSITORY = Path(__file__).resolve().parents[2]
FIXTURE = REPOSITORY / "tests" / "fixtures" / "credentials-v1.json"


@pytest.fixture(autouse=True)
def isolated_home(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """A temporary home directory and no SPINE_* variables."""
    home = tmp_path / "home"
    home.mkdir()
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("USERPROFILE", str(home))
    for name in SPINE_VARIABLES:
        monkeypatch.delenv(name, raising=False)
    return home


@pytest.fixture
def credentials_path(isolated_home: Path) -> Path:
    return isolated_home / ".spine" / "credentials.json"
