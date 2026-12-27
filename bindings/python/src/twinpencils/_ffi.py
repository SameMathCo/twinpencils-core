"""Thread-safe ctypes binding layer for libtwinpencils_ffi (ABI v1)."""

from __future__ import annotations

import ctypes
import json
import os
import sys
import threading
from pathlib import Path
from typing import Any, Optional, Tuple

from .errors import (
    STATUS_ERR_INVALID_UTF8,
    STATUS_OK,
    InvalidUtf8Error,
    TwinPencilsError,
    raise_for_status,
)

EXPECTED_ABI_VERSION = 1

_c_u8_p = ctypes.c_void_p
_c_char_p = ctypes.c_void_p


class TwinPencilsResult(ctypes.Structure):
    """Exact mirror of C struct TwinPencilsResult."""

    _fields_ = [
        ("status", ctypes.c_int32),
        ("data", ctypes.c_void_p),
        ("data_len", ctypes.c_size_t),
        ("error", ctypes.c_void_p),
        ("error_len", ctypes.c_size_t),
    ]


_LOAD_LOCK = threading.Lock()
_CACHED_LIB: Optional[ctypes.CDLL] = None
_CACHED_PATH: Optional[str] = None


def _candidate_library_names() -> Tuple[str, ...]:
    if sys.platform == "darwin":
        return ("libtwinpencils_ffi.dylib",)
    if os.name == "nt":
        return ("twinpencils_ffi.dll",)
    return ("libtwinpencils_ffi.so.1", "libtwinpencils_ffi.so")


def _configure_signatures(lib: ctypes.CDLL) -> None:
    # Metadata & lifecycle (3)
    lib.twinpencils_abi_version.argtypes = []
    lib.twinpencils_abi_version.restype = ctypes.c_uint32

    lib.twinpencils_max_monetary_cents.argtypes = []
    lib.twinpencils_max_monetary_cents.restype = ctypes.c_int64

    lib.twinpencils_result_free.argtypes = [TwinPencilsResult]
    lib.twinpencils_result_free.restype = None

    # 1. Version, Fixed Monthly Contract & Schedule (3)
    lib.twinpencils_core_version.argtypes = []
    lib.twinpencils_core_version.restype = TwinPencilsResult

    lib.twinpencils_calculate_fixed_monthly_json.argtypes = [_c_u8_p, ctypes.c_size_t]
    lib.twinpencils_calculate_fixed_monthly_json.restype = TwinPencilsResult

    lib.twinpencils_calculate_loan_schedule_json.argtypes = [
        _c_u8_p,
        ctypes.c_size_t,
        ctypes.c_int64,
        ctypes.c_int64,
        ctypes.c_uint32,
        ctypes.c_uint8,
        ctypes.c_double,
    ]
    lib.twinpencils_calculate_loan_schedule_json.restype = TwinPencilsResult

    # 2. Transaction Log Conformance (1)
    lib.twinpencils_validate_transaction_log_json.argtypes = [
        _c_u8_p,
        ctypes.c_size_t,
        _c_u8_p,
        ctypes.c_size_t,
    ]
    lib.twinpencils_validate_transaction_log_json.restype = TwinPencilsResult

    # 3. Verification & Difference Explanation (4)
    for name in (
        "twinpencils_verify_loan_json",
        "twinpencils_verify_portfolio_json",
        "twinpencils_explain_loan_differences_json",
        "twinpencils_explain_portfolio_differences_json",
    ):
        fn = getattr(lib, name)
        fn.argtypes = [_c_u8_p, ctypes.c_size_t, _c_u8_p, ctypes.c_size_t]
        fn.restype = TwinPencilsResult

    # 4. Fee Ledger (2)
    lib.twinpencils_replay_fee_ledger_json.argtypes = [_c_u8_p, ctypes.c_size_t]
    lib.twinpencils_replay_fee_ledger_json.restype = TwinPencilsResult

    lib.twinpencils_compare_fee_ledger_json.argtypes = [
        _c_u8_p,
        ctypes.c_size_t,
        _c_u8_p,
        ctypes.c_size_t,
    ]
    lib.twinpencils_compare_fee_ledger_json.restype = TwinPencilsResult

    # 5. Day-Count Calendars & Payoff Quotes (3)
    lib.twinpencils_compare_calendars_json.argtypes = [
        _c_u8_p,
        ctypes.c_size_t,
        _c_u8_p,
        ctypes.c_size_t,
        ctypes.c_int64,
        ctypes.c_int64,
        _c_u8_p,
        ctypes.c_size_t,
        ctypes.c_uint8,
        ctypes.c_double,
    ]
    lib.twinpencils_compare_calendars_json.restype = TwinPencilsResult

    lib.twinpencils_check_calendar_additivity_json.argtypes = [
        _c_u8_p,
        ctypes.c_size_t,
        _c_u8_p,
        ctypes.c_size_t,
        _c_u8_p,
        ctypes.c_size_t,
    ]
    lib.twinpencils_check_calendar_additivity_json.restype = TwinPencilsResult

    lib.twinpencils_calculate_payoff_quote_json.argtypes = [
        ctypes.c_int64,
        ctypes.c_int64,
        _c_u8_p,
        ctypes.c_size_t,
        _c_u8_p,
        ctypes.c_size_t,
        _c_u8_p,
        ctypes.c_size_t,
        _c_u8_p,
        ctypes.c_size_t,
        ctypes.c_int64,
        ctypes.c_uint8,
        ctypes.c_double,
    ]
    lib.twinpencils_calculate_payoff_quote_json.restype = TwinPencilsResult

    # 6. Rounding Matrix, Lifecycle & Forensics (3)
    lib.twinpencils_compare_rounding_modes_json.argtypes = [
        _c_u8_p,
        ctypes.c_size_t,
        ctypes.c_uint32,
    ]
    lib.twinpencils_compare_rounding_modes_json.restype = TwinPencilsResult

    lib.twinpencils_simulate_rounding_lifecycle_json.argtypes = [
        _c_u8_p,
        ctypes.c_size_t,
    ]
    lib.twinpencils_simulate_rounding_lifecycle_json.restype = TwinPencilsResult

    lib.twinpencils_infer_rounding_policy_json.argtypes = [
        ctypes.c_int64,
        ctypes.c_int64,
        ctypes.c_uint32,
        _c_u8_p,
        ctypes.c_size_t,
        ctypes.c_uint8,
        ctypes.c_double,
        ctypes.c_uint8,
        ctypes.c_int64,
    ]
    lib.twinpencils_infer_rounding_policy_json.restype = TwinPencilsResult

    # 7. Payment Timing & Forensics (2)
    lib.twinpencils_evaluate_payment_timing_json.argtypes = [
        _c_u8_p,
        ctypes.c_size_t,
    ]
    lib.twinpencils_evaluate_payment_timing_json.restype = TwinPencilsResult

    lib.twinpencils_infer_payment_timing_json.argtypes = [
        _c_u8_p,
        ctypes.c_size_t,
        ctypes.c_int64,
    ]
    lib.twinpencils_infer_payment_timing_json.restype = TwinPencilsResult

    # 8. DSI Replay & 3-View Re-Amortization (2)
    lib.twinpencils_replay_dsi_loan_json.argtypes = [_c_u8_p, ctypes.c_size_t]
    lib.twinpencils_replay_dsi_loan_json.restype = TwinPencilsResult

    lib.twinpencils_evaluate_dsi_three_view_json.argtypes = [
        _c_u8_p,
        ctypes.c_size_t,
    ]
    lib.twinpencils_evaluate_dsi_three_view_json.restype = TwinPencilsResult

    # 9. Servicing, Certification & Analytics (9)
    for name in (
        "twinpencils_evaluate_servicing_loan_json",
        "twinpencils_certify_servicing_loan_json",
        "twinpencils_compare_interest_methods_json",
        "twinpencils_month_end_totals_json",
        "twinpencils_month_end_portfolio_totals_json",
        "twinpencils_split_between_owners_json",
        "twinpencils_find_modification_terms_json",
        "twinpencils_calculate_dated_apr_json",
        "twinpencils_calculate_period_interest_json",
        "twinpencils_calculate_precomputed_rebate_json",
        "twinpencils_analyze_respa_escrow_json",
        "twinpencils_evaluate_pmi_schedule_json",
        "twinpencils_evaluate_arm_schedule_json",
        "twinpencils_evaluate_buydown_schedule_json",
        "twinpencils_certify_mortgage_servicing_json",
        "twinpencils_evaluate_revolving_cycle_json",
        "twinpencils_evaluate_heloc_schedule_json",
        "twinpencils_certify_revolving_account_json",
        "twinpencils_evaluate_credit_facility_json",
        "twinpencils_evaluate_mca_factor_loan_json",
        "twinpencils_evaluate_lease_schedule_json",
    ):
        fn = getattr(lib, name)
        fn.argtypes = [_c_u8_p, ctypes.c_size_t]
        fn.restype = TwinPencilsResult

    lib.twinpencils_generate_payoff_schedule_json.argtypes = [
        _c_u8_p,
        ctypes.c_size_t,
        _c_u8_p,
        ctypes.c_size_t,
        _c_u8_p,
        ctypes.c_size_t,
    ]
    lib.twinpencils_generate_payoff_schedule_json.restype = TwinPencilsResult

    lib.twinpencils_evaluate_servicing_portfolio_json.argtypes = [
        _c_u8_p,
        ctypes.c_size_t,
        _c_u8_p,
        ctypes.c_size_t,
    ]
    lib.twinpencils_evaluate_servicing_portfolio_json.restype = TwinPencilsResult


def get_lib() -> ctypes.CDLL:
    """Lazily load and verify libtwinpencils_ffi in a thread-safe manner."""
    global _CACHED_LIB, _CACHED_PATH
    env_path = os.environ.get("TWINPENCILS_LIB_PATH")
    with _LOAD_LOCK:
        if _CACHED_LIB is not None and (env_path is None or env_path == _CACHED_PATH):
            return _CACHED_LIB

        candidates = []
        if env_path:
            candidates.append(env_path)
        else:
            pkg_dir = Path(__file__).resolve().parent
            for name in _candidate_library_names():
                candidates.append(str(pkg_dir / name))
            candidates.extend(_candidate_library_names())

        last_err: Optional[Exception] = None
        for path in candidates:
            try:
                lib = ctypes.CDLL(path)
                _configure_signatures(lib)
                abi = int(lib.twinpencils_abi_version())
                if abi != EXPECTED_ABI_VERSION:
                    raise TwinPencilsError(
                        f"Incompatible twinpencils-ffi ABI version {abi}; expected {EXPECTED_ABI_VERSION}"
                    )
                _CACHED_LIB = lib
                _CACHED_PATH = env_path
                return lib
            except OSError as exc:
                last_err = exc

        raise TwinPencilsError(
            "Failed to load libtwinpencils_ffi. Build crates/twinpencils-ffi and set "
            f"TWINPENCILS_LIB_PATH. Last error: {last_err}"
        )


def encode_utf8(value: str, name: str) -> Tuple[Optional[bytes], int]:
    """Encode a Python str to UTF-8 bytes, rejecting embedded NUL bytes."""
    if not isinstance(value, str):
        raise TypeError(f"{name} must be a str, got {type(value).__name__}")
    raw = value.encode("utf-8")
    if b"\x00" in raw:
        raise InvalidUtf8Error(
            f"Embedded NUL byte is not allowed in `{name}`",
            status=STATUS_ERR_INVALID_UTF8,
        )
    if not raw:
        return None, 0
    return raw, len(raw)


def encode_json_arg(value: Any, name: str) -> Tuple[Optional[bytes], int]:
    """Accept either a pre-serialized JSON string or a JSON-serializable Python value."""
    if isinstance(value, str):
        return encode_utf8(value, name)
    return encode_utf8(json.dumps(value, separators=(",", ":"), allow_nan=True), name)


def encode_optional_json_arg(value: Any, name: str) -> Tuple[Optional[bytes], int]:
    if value is None:
        return None, 0
    return encode_json_arg(value, name)


def consume_result(lib: ctypes.CDLL, res: TwinPencilsResult, *, parse_json: bool = True) -> Any:
    """Copy bytes out of TwinPencilsResult, always freeing native allocations."""
    try:
        status = int(res.status)
        if status == STATUS_OK:
            if not res.data:
                return None if parse_json else ""
            raw = ctypes.string_at(res.data, res.data_len)
            text = raw.decode("utf-8")
            return json.loads(text) if parse_json else text

        if res.error:
            err_raw = ctypes.string_at(res.error, res.error_len)
            err_text = err_raw.decode("utf-8", errors="replace")
        else:
            err_text = f"TwinPencils FFI error (status={status})"
        raise_for_status(status, err_text)
    finally:
        lib.twinpencils_result_free(res)
