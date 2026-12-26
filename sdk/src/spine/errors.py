"""Errors raised by the Spine SDK."""

from __future__ import annotations

from typing import Optional


class SpineError(Exception):
    """Base class of every error the Spine SDK raises."""


class APIError(SpineError):
    """The Spine API answered with an error, or could not be reached.

    ``status`` is the HTTP status, or ``None`` when no answer arrived.
    ``detail`` is the server's own message when it sent one.
    """

    def __init__(self, message: str, *, status: Optional[int] = None, detail: Optional[str] = None) -> None:
        super().__init__(message)
        self.status = status
        self.detail = detail


class AuthenticationError(APIError):
    """The API key was missing, wrong or revoked (HTTP 401)."""
