"""The credentials file shared with the ``spine`` command-line tool.

One JSON document, by default ``~/.spine/credentials.json``::

    {
      "version": 1,
      "default": "<key id>",
      "keys": {
        "<key id>": {
          "type": "manual",
          "key": "<the API key>",
          "name": "<key name>",
          "note": "<key note>",
          "details": {
            "org_details": {"id": "<uuid>", "name": "<organization>"},
            "user_details": {"id": "<uuid>", "email": "<email>"}
          }
        }
      }
    }

The file holds live API keys. Its directory is created with mode 0700 and the
file is written with mode 0600 through a temporary file and a rename, so it is
never seen half written. Fields this version does not know are kept when the
file is rewritten.
"""

from __future__ import annotations

import json
import os
import tempfile
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Dict, Mapping, Optional, Union

from .errors import SpineError

FILE_VERSION = 1
ENV_CREDENTIALS_FILE = "SPINE_CREDENTIALS_FILE"
KEY_TYPES = ("manual", "generated")

_RECORD_FIELDS = ("type", "key", "name", "note", "details")


def default_credentials_path() -> Path:
    """Return ``SPINE_CREDENTIALS_FILE`` when set, else ``~/.spine/credentials.json``."""
    override = os.environ.get(ENV_CREDENTIALS_FILE, "").strip()
    if override:
        return Path(override)
    return Path.home() / ".spine" / "credentials.json"


@dataclass(frozen=True)
class StoredKey:
    """One stored API key.

    ``type`` is ``"manual"`` for a key the user pasted at login and
    ``"generated"`` for a key minted for one machine. ``details`` says who
    the key belongs to, as the server reported it at login.
    """

    key: str
    name: str
    type: str = "manual"
    note: Optional[str] = None
    details: Optional[Mapping[str, Any]] = None
    extra: Mapping[str, Any] = field(default_factory=dict)

    @property
    def organization(self) -> Optional[str]:
        """The name of the organization the key belongs to, if stored."""
        return _nested(self.details, "org_details", "name")

    @property
    def email(self) -> Optional[str]:
        """The email of the user the key belongs to, if stored."""
        return _nested(self.details, "user_details", "email")

    def to_dict(self) -> Dict[str, Any]:
        document: Dict[str, Any] = {"type": self.type, "key": self.key, "name": self.name}
        if self.note is not None:
            document["note"] = self.note
        if self.details is not None:
            document["details"] = dict(self.details)
        document.update(self.extra)
        return document

    @classmethod
    def from_dict(cls, document: Mapping[str, Any]) -> "StoredKey":
        _check_record(document)
        return cls(
            key=document["key"],
            name=document["name"],
            type=document["type"],
            note=document.get("note"),
            details=document.get("details"),
            extra={k: v for k, v in document.items() if k not in _RECORD_FIELDS},
        )


class CredentialStore:
    """Named API keys with an optional default, kept in one JSON file."""

    def __init__(self, path: Union[str, "os.PathLike[str]", None] = None) -> None:
        self.path = Path(path) if path is not None else default_credentials_path()

    def default_key_id(self) -> Optional[str]:
        """The id of the default key, or ``None`` when no default is set or it
        points at a key that is no longer stored."""
        document = self._load()
        default = document.get("default")
        return default if default in document["keys"] else None

    def default_key(self) -> Optional[StoredKey]:
        """The default key, or ``None``."""
        document = self._load()
        record = document["keys"].get(document.get("default"))
        return StoredKey.from_dict(record) if record is not None else None

    def get_key(self, key_id: str) -> Optional[StoredKey]:
        record = self._load()["keys"].get(key_id)
        return StoredKey.from_dict(record) if record is not None else None

    def add_key(self, key_id: str, record: StoredKey) -> None:
        """Store ``record`` under ``key_id``, replacing any record already there."""
        document = self._load()
        document["keys"][key_id] = record.to_dict()
        _check_record(document["keys"][key_id])
        self._save(document)

    def set_default(self, key_id: str) -> None:
        """Make ``key_id`` the default key. It must be stored already."""
        document = self._load()
        if key_id not in document["keys"]:
            raise SpineError(f"No credential is stored under '{key_id}'")
        document["default"] = key_id
        self._save(document)

    def delete_key(self, key_id: str) -> bool:
        """Remove the key stored under ``key_id``; the default is cleared when
        it pointed at this key. Returns whether a key was removed."""
        document = self._load()
        if key_id not in document["keys"]:
            return False
        del document["keys"][key_id]
        if document.get("default") == key_id:
            document["default"] = None
        self._save(document)
        return True

    def _load(self) -> Dict[str, Any]:
        try:
            raw = self.path.read_text(encoding="utf-8")
        except FileNotFoundError:
            return {"version": FILE_VERSION, "keys": {}}
        except OSError as error:
            raise SpineError(f"Could not read the credentials file {self.path}: {error}") from error
        try:
            document = json.loads(raw)
            _check_document(document)
        except ValueError as error:
            raise SpineError(f"The credentials file {self.path} is not valid: {error}") from error
        document.setdefault("version", FILE_VERSION)
        document.setdefault("keys", {})
        return document

    def _save(self, document: Mapping[str, Any]) -> None:
        # A fixed layout: version, default, keys (sorted by id), then anything else.
        ordered: Dict[str, Any] = {"version": document["version"]}
        if document.get("default") is not None:
            ordered["default"] = document["default"]
        ordered["keys"] = {key_id: document["keys"][key_id] for key_id in sorted(document["keys"])}
        for name, value in document.items():
            if name not in ("version", "default", "keys"):
                ordered[name] = value
        text = json.dumps(ordered, indent=2, ensure_ascii=False) + "\n"

        directory = self.path.parent
        try:
            if not directory.is_dir():
                directory.mkdir(mode=0o700, parents=True, exist_ok=True)
                # The mode given to mkdir is masked by the umask; set it exactly.
                directory.chmod(0o700)
            # mkstemp creates the file readable by the owner only, next to the
            # destination, so the rename stays on one filesystem.
            descriptor, temporary = tempfile.mkstemp(dir=directory, prefix=f".{self.path.name}.")
            try:
                with os.fdopen(descriptor, "w", encoding="utf-8") as handle:
                    handle.write(text)
                    handle.flush()
                    os.fsync(handle.fileno())
                os.chmod(temporary, 0o600)
                os.replace(temporary, self.path)
            except BaseException:
                try:
                    os.unlink(temporary)
                except OSError:
                    pass
                raise
        except OSError as error:
            raise SpineError(f"Could not write the credentials file {self.path}: {error}") from error


def _nested(mapping: Optional[Mapping[str, Any]], outer: str, inner: str) -> Optional[str]:
    if not isinstance(mapping, Mapping):
        return None
    section = mapping.get(outer)
    if not isinstance(section, Mapping):
        return None
    value = section.get(inner)
    return value if isinstance(value, str) else None


def _check_document(document: Any) -> None:
    """Raise ValueError unless ``document`` is a version 1 credentials file."""
    if not isinstance(document, dict):
        raise ValueError("expected a JSON object")
    version = document.get("version", FILE_VERSION)
    if type(version) is not int or version != FILE_VERSION:
        raise ValueError(
            f"unsupported file version {json.dumps(version)} "
            f"(this version of the SDK reads version {FILE_VERSION})"
        )
    default = document.get("default")
    if default is not None and not isinstance(default, str):
        raise ValueError("'default' must be a string")
    keys = document.get("keys", {})
    if not isinstance(keys, dict):
        raise ValueError("'keys' must be an object")
    for key_id, record in keys.items():
        try:
            _check_record(record)
        except ValueError as error:
            raise ValueError(f"key '{key_id}': {error}") from None


def _check_record(record: Any) -> None:
    if not isinstance(record, Mapping):
        raise ValueError("expected an object")
    if record.get("type") not in KEY_TYPES:
        raise ValueError(f"'type' must be one of {', '.join(KEY_TYPES)}")
    for name in ("key", "name"):
        if not isinstance(record.get(name), str):
            raise ValueError(f"'{name}' must be a string")
    if record.get("note") is not None and not isinstance(record["note"], str):
        raise ValueError("'note' must be a string")
    details = record.get("details")
    if details is None:
        return
    if _nested(details, "org_details", "name") is None:
        raise ValueError("'details.org_details.name' must be a string")
    if _nested(details, "user_details", "email") is None:
        raise ValueError("'details.user_details.email' must be a string")
