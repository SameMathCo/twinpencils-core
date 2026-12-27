"""TwinPencils Core Python SDK (zero-dependency ctypes bindings for ABI v1)."""

from .client import *  # noqa: F401,F403
from .client import __all__ as _client_all
from .errors import (
    STATUS_ERR_ENGINE,
    STATUS_ERR_INTERNAL_PANIC,
    STATUS_ERR_INVALID_JSON,
    STATUS_ERR_INVALID_UTF8,
    STATUS_ERR_NULL_POINTER,
    STATUS_OK,
    EngineError,
    InternalPanicError,
    InvalidJsonError,
    InvalidUtf8Error,
    NullPointerError,
    TwinPencilsError,
)

__version__ = "0.18.0"

__all__ = [
    "__version__",
    "STATUS_OK",
    "STATUS_ERR_NULL_POINTER",
    "STATUS_ERR_INVALID_UTF8",
    "STATUS_ERR_INVALID_JSON",
    "STATUS_ERR_ENGINE",
    "STATUS_ERR_INTERNAL_PANIC",
    "TwinPencilsError",
    "NullPointerError",
    "InvalidUtf8Error",
    "InvalidJsonError",
    "EngineError",
    "InternalPanicError",
] + list(_client_all)
