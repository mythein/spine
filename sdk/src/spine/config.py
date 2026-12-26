"""Where the Spine API lives.

The command-line tool resolves the base URL the same way, so the two never
disagree about which server ``SPINE_BASE_URL`` points at.
"""

from __future__ import annotations

import os
from typing import Optional

DEFAULT_BASE_URL = "https://api.cerebellar.si"
ENV_BASE_URL = "SPINE_BASE_URL"


def resolve_base_url(base_url: Optional[str] = None) -> str:
    """Return the API base URL: the argument, else ``SPINE_BASE_URL``, else the default.

    Empty values count as unset. Trailing slashes are dropped, so a path can
    be appended to the result.
    """
    for candidate in (base_url, os.environ.get(ENV_BASE_URL)):
        if candidate is not None and candidate.strip():
            return candidate.strip().rstrip("/")
    return DEFAULT_BASE_URL
