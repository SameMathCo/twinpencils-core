"""Typed exceptions mapped from TwinPencils C ABI status codes."""

from __future__ import annotations

STATUS_OK = 0
STATUS_ERR_NULL_POINTER = 1
STATUS_ERR_INVALID_UTF8 = 2
STATUS_ERR_INVALID_JSON = 3
STATUS_ERR_ENGINE = 4
STATUS_ERR_INTERNAL_PANIC = 5


class TwinPencilsError(Exception):
    """Base exception for all TwinPencils FFI errors."""

    def __init__(self, message: str, status: int = STATUS_ERR_ENGINE) -> None:
        super().__init__(message)
        self.status = status
        self.message = message


class NullPointerError(TwinPencilsError):
    """Raised when the C ABI reports TWINPENCILS_ERR_NULL_POINTER (1)."""


class InvalidUtf8Error(TwinPencilsError):
    """Raised on invalid UTF-8 or embedded NUL bytes (status 2)."""


class InvalidJsonError(TwinPencilsError):
    """Raised on malformed JSON or schema-rejected fields (status 3)."""


class EngineError(TwinPencilsError):
    """Raised on domain validation, boundary, or arithmetic errors (status 4)."""


class InternalPanicError(TwinPencilsError):
    """Raised when a panic was caught at the Rust FFI boundary (status 5)."""


_STATUS_TO_ERROR = {
    STATUS_ERR_NULL_POINTER: NullPointerError,
    STATUS_ERR_INVALID_UTF8: InvalidUtf8Error,
    STATUS_ERR_INVALID_JSON: InvalidJsonError,
    STATUS_ERR_ENGINE: EngineError,
    STATUS_ERR_INTERNAL_PANIC: InternalPanicError,
}


def raise_for_status(status: int, message: str) -> None:
    """Raise the matching typed exception for a non-zero C ABI status."""
    exc_cls = _STATUS_TO_ERROR.get(status, TwinPencilsError)
    raise exc_cls(message, status=status)
