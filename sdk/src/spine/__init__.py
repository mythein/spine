"""Python SDK for the Spine training and serving API.

This version covers what the ``spine`` command-line tool does: which API key
and base URL to use (it reads the credentials file that ``spine auth login``
writes), and :class:`Client`, which asks the API who the key belongs to, what
the balance is, what GPU time costs and what was used, creates tasks and
uploads their files, starts and follows training runs, serves models and asks
them, and manages checkpoints and session traces. The lower-level training and
sampling clients are not part of it yet.
"""

from .auth import ENV_API_KEY, get_api_key, has_credentials, resolve_api_key
from .client import Balance, Client, Price, WhoAmI, progress_bar
from .config import DEFAULT_BASE_URL, ENV_BASE_URL, resolve_base_url
from .credentials import (
    ENV_CREDENTIALS_FILE,
    CredentialStore,
    StoredKey,
    default_credentials_path,
)
from .errors import APIError, AuthenticationError, SpineError

__version__ = "0.8.1"

__all__ = [
    "APIError",
    "AuthenticationError",
    "progress_bar",
    "Balance",
    "Client",
    "DEFAULT_BASE_URL",
    "ENV_API_KEY",
    "ENV_BASE_URL",
    "ENV_CREDENTIALS_FILE",
    "CredentialStore",
    "Price",
    "SpineError",
    "StoredKey",
    "WhoAmI",
    "__version__",
    "default_credentials_path",
    "get_api_key",
    "has_credentials",
    "resolve_api_key",
    "resolve_base_url",
]
