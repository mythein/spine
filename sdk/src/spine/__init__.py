"""Python SDK for the Spine training and serving API.

This first version resolves configuration only: which API key and which
base URL to use. It reads the credentials file that ``spine auth login``
writes. Training and sampling clients are not part of it yet.
"""

from .auth import ENV_API_KEY, get_api_key, has_credentials, resolve_api_key
from .config import DEFAULT_BASE_URL, ENV_BASE_URL, resolve_base_url
from .credentials import (
    ENV_CREDENTIALS_FILE,
    CredentialStore,
    StoredKey,
    default_credentials_path,
)
from .errors import SpineError

__version__ = "0.1.0"

__all__ = [
    "DEFAULT_BASE_URL",
    "ENV_API_KEY",
    "ENV_BASE_URL",
    "ENV_CREDENTIALS_FILE",
    "CredentialStore",
    "SpineError",
    "StoredKey",
    "__version__",
    "default_credentials_path",
    "get_api_key",
    "has_credentials",
    "resolve_api_key",
    "resolve_base_url",
]
