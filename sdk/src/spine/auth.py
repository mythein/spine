"""Which API key the SDK uses.

The order is the same as in the ``spine`` command-line tool:

1. the key passed by the caller,
2. the ``SPINE_API_KEY`` environment variable,
3. the default credential stored by ``spine auth login``.

Empty values count as unset. Nothing here contacts the server.
"""

from __future__ import annotations

import os
from typing import Optional, Union

from .credentials import CredentialStore
from .errors import SpineError

ENV_API_KEY = "SPINE_API_KEY"

MISSING_API_KEY_MESSAGE = (
    "No Spine API key is available: pass api_key, set the SPINE_API_KEY "
    "environment variable, or store a key with `spine auth login`"
)

_Path = Union[str, "os.PathLike[str]", None]


def resolve_api_key(api_key: Optional[str] = None, *, credentials_path: _Path = None) -> str:
    """Return the API key to use, or raise :class:`SpineError` when there is none.

    Also raises :class:`SpineError` when the stored credentials are needed
    but the file cannot be read.
    """
    for candidate in (api_key, os.environ.get(ENV_API_KEY)):
        if candidate is not None and candidate.strip():
            return candidate.strip()
    record = CredentialStore(credentials_path).default_key()
    if record is None:
        raise SpineError(MISSING_API_KEY_MESSAGE)
    return record.key


def get_api_key(*, credentials_path: _Path = None) -> Optional[str]:
    """Return the configured API key, or ``None`` when none is available.

    Unlike :func:`resolve_api_key`, an unreadable credentials file counts as
    "none" instead of raising.
    """
    try:
        return resolve_api_key(credentials_path=credentials_path)
    except SpineError:
        return None


def has_credentials(*, credentials_path: _Path = None) -> bool:
    """Return whether an API key is available, without contacting the server."""
    return get_api_key(credentials_path=credentials_path) is not None
