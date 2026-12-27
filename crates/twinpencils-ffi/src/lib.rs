//! Hardened C ABI (`cdylib` / `staticlib` / `rlib`) boundary for `twinpencils-core` `v0.18.0`.
//!
//! Exports 48 `extern "C"` symbols (3 metadata/lifecycle + 43 core APIs matching
//! `crates/twinpencils-wasm/src/lib.rs` + 2 pointer-ABI dispatch helpers).
//!
//! Safety & Security Guarantees:
//! - Every `extern "C"` entrypoint catches panics (`std::panic::catch_unwind`) so unwinding never crosses FFI.
//! - Every string argument uses explicit `(ptr, len)` byte slices with max-length (64 MiB), null-pointer,
//!   UTF-8, and embedded-NUL checks.
//! - Optional `f64` inputs reject `NaN` and `±Infinity` when enabled (`has_* != 0`).
//! - Zero global mutable state (stateless and thread-safe).
//! - Structured `TwinPencilsResult` cleanly separates `status == 0` (`data`) from non-zero errors (`error`).

use serde_json::Value;
use std::ffi::CString;
use std::os::raw::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::slice;
use twinpencils_core::calendar::{
    calculate_payoff_quote_with_rate_pct, check_calendar_additivity,
    compare_calendars_with_rate_pct, DayCountConvention,
};
use twinpencils_core::closed_end::{
    calculate_period_interest, calculate_precomputed_rebate, PeriodInterestInput,
    PrecomputedRebateInput,
};
use twinpencils_core::commercial::{
    evaluate_credit_facility, evaluate_lease_schedule, evaluate_mca_factor_loan,
    CreditFacilityInput, LeaseScheduleInput, McaFactorLoanInput,
};
use twinpencils_core::date::Ymd;
use twinpencils_core::dsi::{evaluate_dsi_three_view, replay_dsi_loan, DsiInput, DsiReamortInput};
use twinpencils_core::fee_ledger::{
    compare_fee_ledger, replay_fee_ledger, FeeLedgerInput, ServicerFeeStatement,
};
use twinpencils_core::fixed_monthly::{
    calculate_fixed_monthly_value, try_build_fixed_monthly_schedule_with_rate_pct,
};
use twinpencils_core::formal_proofs::certify_servicing_loan;
use twinpencils_core::mortgage::{
    analyze_respa_escrow, certify_mortgage_servicing, evaluate_arm_schedule,
    evaluate_buydown_schedule, evaluate_pmi_schedule, ArmScheduleInput, BuydownScheduleInput,
    MortgageCertificationInput, PmiScheduleInput, RespaEscrowInput,
};
use twinpencils_core::revolving::{
    certify_revolving_account, evaluate_heloc_schedule, evaluate_revolving_cycle,
    HelocScheduleInput, RevolvingCertificationInput, RevolvingCycleInput,
};
use twinpencils_core::rounding::{
    compare_all_rounding_modes, infer_rounding_policy_with_options, simulate_rounding_lifecycle,
    RoundingMode, RoundingSimulationInput,
};
use twinpencils_core::servicing::{
    compare_interest_methods_from_json, diagnose_json_value_error, evaluate_servicing_loan,
    evaluate_servicing_portfolio_values, find_modification_terms, generate_payoff_schedule,
    month_end_portfolio_totals, month_end_totals, split_between_owners,
    FindModificationTermsInput, MonthEndPortfolioTotalsInput, MonthEndTotalsInput,
    ServicingLoanInput, ServicingPortfolioOptions, SplitBetweenOwnersInput,
};
use twinpencils_core::tila::{calculate_dated_apr, DatedAprInput};
use twinpencils_core::timing::{
    evaluate_payment_timing, infer_payment_timing_rule, TimingEvaluationInput,
};
use twinpencils_core::transaction_log::validate_transaction_log;
use twinpencils_core::verify::{
    explain_loan_differences_value, explain_portfolio_differences_values, verify_loan_value,
    verify_portfolio_values,
};
use twinpencils_core::MAX_MONETARY_CENTS;

pub const TWINPENCILS_FFI_ABI_VERSION: u32 = 1;
pub const MAX_FFI_INPUT_BYTES: usize = 64 * 1024 * 1024;

pub const TWINPENCILS_OK: i32 = 0;
pub const TWINPENCILS_ERR_NULL_POINTER: i32 = 1;
pub const TWINPENCILS_ERR_INVALID_UTF8: i32 = 2;
pub const TWINPENCILS_ERR_INVALID_JSON: i32 = 3;
pub const TWINPENCILS_ERR_ENGINE: i32 = 4;
pub const TWINPENCILS_ERR_INTERNAL_PANIC: i32 = 5;

#[repr(C)]
pub struct TwinPencilsResult {
    pub status: i32,
    pub data: *mut c_char,
    pub data_len: usize,
    pub error: *mut c_char,
    pub error_len: usize,
}

struct FfiErr {
    status: i32,
    message: String,
}

impl FfiErr {
    fn null_ptr(name: &str) -> Self {
        Self {
            status: TWINPENCILS_ERR_NULL_POINTER,
            message: format!("Null pointer passed for non-empty argument `{}`", name),
        }
    }

    fn invalid_utf8(name: &str, detail: &str) -> Self {
        Self {
            status: TWINPENCILS_ERR_INVALID_UTF8,
            message: format!("Invalid UTF-8 in `{}`: {}", name, detail),
        }
    }

    fn invalid_json(e: impl ToString) -> Self {
        Self {
            status: TWINPENCILS_ERR_INVALID_JSON,
            message: e.to_string(),
        }
    }

    fn engine(e: impl ToString) -> Self {
        Self {
            status: TWINPENCILS_ERR_ENGINE,
            message: e.to_string(),
        }
    }
}

fn into_c_string_sanitized(s: String) -> (*mut c_char, usize) {
    let clean = if s.as_bytes().contains(&0) {
        s.replace('\0', "?")
    } else {
        s
    };
    let len = clean.len();
    let ptr = CString::new(clean)
        .expect("NUL-sanitized string converts to CString")
        .into_raw();
    (ptr, len)
}

fn ok_result(payload: String) -> TwinPencilsResult {
    let (data, data_len) = into_c_string_sanitized(payload);
    TwinPencilsResult {
        status: TWINPENCILS_OK,
        data,
        data_len,
        error: ptr::null_mut(),
        error_len: 0,
    }
}

fn err_result(status: i32, message: String) -> TwinPencilsResult {
    let (error, error_len) = into_c_string_sanitized(message);
    TwinPencilsResult {
        status,
        data: ptr::null_mut(),
        data_len: 0,
        error,
        error_len,
    }
}

fn ffi_guard<F>(f: F) -> TwinPencilsResult
where
    F: FnOnce() -> Result<String, FfiErr>,
{
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(payload)) => ok_result(payload),
        Ok(Err(e)) => err_result(e.status, e.message),
        Err(panic_payload) => {
            let detail = if let Some(s) = panic_payload.downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = panic_payload.downcast_ref::<String>() {
                s.clone()
            } else {
                "unexpected panic inside twinpencils-ffi".to_string()
            };
            err_result(TWINPENCILS_ERR_INTERNAL_PANIC, detail)
        }
    }
}

/// # Safety
/// Caller must ensure that if `len > 0`, `ptr` is valid for reads of `len` bytes.
unsafe fn read_utf8_arg<'a>(
    ptr: *const u8,
    len: usize,
    name: &str,
) -> Result<&'a str, FfiErr> {
    if len == 0 {
        return Ok("");
    }
    if len > MAX_FFI_INPUT_BYTES {
        return Err(FfiErr::engine(format!(
            "Argument `{}` exceeds maximum FFI input size of {} bytes",
            name, MAX_FFI_INPUT_BYTES
        )));
    }
    if ptr.is_null() {
        return Err(FfiErr::null_ptr(name));
    }
    let bytes = slice::from_raw_parts(ptr, len);
    if bytes.contains(&0) {
        return Err(FfiErr::invalid_utf8(name, "embedded NUL byte rejected"));
    }
    std::str::from_utf8(bytes).map_err(|e| FfiErr::invalid_utf8(name, &e.to_string()))
}

fn optional_finite_f64(has_flag: u8, value: f64, name: &str) -> Result<Option<f64>, FfiErr> {
    if has_flag == 0 {
        return Ok(None);
    }
    if !value.is_finite() {
        return Err(FfiErr::engine(format!("{} must be finite", name)));
    }
    Ok(Some(value))
}

fn parse_json_value(s: &str) -> Result<Value, FfiErr> {
    serde_json::from_str(s).map_err(FfiErr::invalid_json)
}

macro_rules! parse_json {
    ($s:expr) => {
        serde_json::from_str($s).map_err(FfiErr::invalid_json)
    };
}

macro_rules! to_json {
    ($val:expr) => {
        serde_json::to_string($val).map_err(FfiErr::engine)
    };
}

fn loan_id_from_value<'a>(val: &'a Value, fallback: &'a str) -> &'a str {
    val.get("id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
}

// =============================================================================
// Metadata & Lifecycle (3 symbols)
// =============================================================================

#[no_mangle]
pub extern "C" fn twinpencils_abi_version() -> u32 {
    TWINPENCILS_FFI_ABI_VERSION
}

#[no_mangle]
pub extern "C" fn twinpencils_max_monetary_cents() -> i64 {
    MAX_MONETARY_CENTS
}

/// Releases heap buffers stored in a `TwinPencilsResult` returned by this library.
///
/// # Safety
/// `result.data` and `result.error` must each either be NULL or have been returned
/// by a `twinpencils_*` function and not yet freed.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_result_free(result: TwinPencilsResult) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !result.data.is_null() {
            drop(CString::from_raw(result.data));
        }
        if !result.error.is_null() {
            drop(CString::from_raw(result.error));
        }
    }));
}

// =============================================================================
// 1. Version, Fixed Monthly Contract & General Schedule (3 symbols)
// =============================================================================

#[no_mangle]
pub extern "C" fn twinpencils_core_version() -> TwinPencilsResult {
    ffi_guard(|| Ok(format!("twinpencils-core {} (Rust/FFI)", env!("CARGO_PKG_VERSION"))))
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_calculate_fixed_monthly_json(
    request_ptr: *const u8,
    request_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let req_s = read_utf8_arg(request_ptr, request_len, "request")?;
        let val = parse_json_value(req_s)?;
        let out = calculate_fixed_monthly_value(&val);
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_calculate_loan_schedule_json(
    start_date_ptr: *const u8,
    start_date_len: usize,
    principal_cents: i64,
    annual_rate_bps: i64,
    term_months: u32,
    has_annual_rate_pct: u8,
    annual_rate_pct: f64,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let start_s = read_utf8_arg(start_date_ptr, start_date_len, "start_date")?;
        let start = Ymd::parse(start_s).ok_or_else(|| FfiErr::engine("Invalid startDate"))?;
        let rate_pct = optional_finite_f64(has_annual_rate_pct, annual_rate_pct, "annualRatePct")?;
        let sched = try_build_fixed_monthly_schedule_with_rate_pct(
            start,
            principal_cents,
            annual_rate_bps,
            rate_pct,
            term_months,
        )
        .map_err(FfiErr::engine)?;
        to_json!(&sched)
    })
}

// =============================================================================
// 2. Transaction Log Conformance (1 symbol)
// =============================================================================

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_validate_transaction_log_json(
    log_ptr: *const u8,
    log_len: usize,
    catalog_ptr: *const u8,
    catalog_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let log_s = read_utf8_arg(log_ptr, log_len, "log")?;
        let catalog_s = read_utf8_arg(catalog_ptr, catalog_len, "catalog")?;
        let log = parse_json_value(log_s)?;
        let catalog = parse_json_value(catalog_s)?;
        let out = validate_transaction_log(&log, &catalog);
        to_json!(&out)
    })
}

// =============================================================================
// 3. Verification & Difference Explanation (4 symbols)
// =============================================================================

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_verify_loan_json(
    case_ptr: *const u8,
    case_len: usize,
    as_of_ptr: *const u8,
    as_of_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let case_s = read_utf8_arg(case_ptr, case_len, "case")?;
        let as_of_s = read_utf8_arg(as_of_ptr, as_of_len, "as_of")?;
        let val = parse_json_value(case_s)?;
        let out = verify_loan_value(&val, as_of_s).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_verify_portfolio_json(
    cases_ptr: *const u8,
    cases_len: usize,
    as_of_ptr: *const u8,
    as_of_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let cases_s = read_utf8_arg(cases_ptr, cases_len, "cases")?;
        let as_of_s = read_utf8_arg(as_of_ptr, as_of_len, "as_of")?;
        let vals: Vec<Value> = parse_json!(cases_s)?;
        let out = verify_portfolio_values(&vals, as_of_s).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_explain_loan_differences_json(
    case_ptr: *const u8,
    case_len: usize,
    as_of_ptr: *const u8,
    as_of_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let case_s = read_utf8_arg(case_ptr, case_len, "case")?;
        let as_of_s = read_utf8_arg(as_of_ptr, as_of_len, "as_of")?;
        let val = parse_json_value(case_s)?;
        let out = explain_loan_differences_value(&val, as_of_s).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_explain_portfolio_differences_json(
    cases_ptr: *const u8,
    cases_len: usize,
    as_of_ptr: *const u8,
    as_of_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let cases_s = read_utf8_arg(cases_ptr, cases_len, "cases")?;
        let as_of_s = read_utf8_arg(as_of_ptr, as_of_len, "as_of")?;
        let vals: Vec<Value> = parse_json!(cases_s)?;
        let out = explain_portfolio_differences_values(&vals, as_of_s).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

// =============================================================================
// 4. Fee Ledger Replay & Comparison (2 symbols)
// =============================================================================

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_replay_fee_ledger_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let input: FeeLedgerInput = parse_json!(input_s)?;
        let out = replay_fee_ledger(&input);
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_compare_fee_ledger_json(
    result_ptr: *const u8,
    result_len: usize,
    statement_ptr: *const u8,
    statement_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let result_s = read_utf8_arg(result_ptr, result_len, "result")?;
        let statement_s = read_utf8_arg(statement_ptr, statement_len, "statement")?;
        let result = parse_json_value(result_s)?;
        let statement: Option<ServicerFeeStatement> = {
            let trimmed = statement_s.trim();
            if trimmed.is_empty() || trimmed == "null" {
                None
            } else {
                Some(parse_json!(trimmed)?)
            }
        };
        let out = compare_fee_ledger(&result, statement.as_ref());
        to_json!(&out)
    })
}

// =============================================================================
// 5. Day-Count Calendars & Payoff Quotes (3 symbols)
// =============================================================================

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn twinpencils_compare_calendars_json(
    start_date_ptr: *const u8,
    start_date_len: usize,
    end_date_ptr: *const u8,
    end_date_len: usize,
    principal_cents: i64,
    annual_rate_bps: i64,
    rounding_mode_json_ptr: *const u8,
    rounding_mode_json_len: usize,
    has_annual_rate_pct: u8,
    annual_rate_pct: f64,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let start_s = read_utf8_arg(start_date_ptr, start_date_len, "start_date")?;
        let end_s = read_utf8_arg(end_date_ptr, end_date_len, "end_date")?;
        let mode_s = read_utf8_arg(
            rounding_mode_json_ptr,
            rounding_mode_json_len,
            "rounding_mode_json",
        )?;
        let mode: RoundingMode = parse_json!(mode_s)?;
        let rate_pct = optional_finite_f64(has_annual_rate_pct, annual_rate_pct, "annualRatePct")?;
        let out = compare_calendars_with_rate_pct(
            start_s,
            end_s,
            principal_cents,
            annual_rate_bps,
            rate_pct,
            mode,
        )
        .map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_check_calendar_additivity_json(
    start_date_ptr: *const u8,
    start_date_len: usize,
    mid_date_ptr: *const u8,
    mid_date_len: usize,
    end_date_ptr: *const u8,
    end_date_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let start_s = read_utf8_arg(start_date_ptr, start_date_len, "start_date")?;
        let mid_s = read_utf8_arg(mid_date_ptr, mid_date_len, "mid_date")?;
        let end_s = read_utf8_arg(end_date_ptr, end_date_len, "end_date")?;
        let out = check_calendar_additivity(start_s, mid_s, end_s).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn twinpencils_calculate_payoff_quote_json(
    principal_cents: i64,
    annual_rate_bps: i64,
    last_payment_date_ptr: *const u8,
    last_payment_date_len: usize,
    payoff_date_ptr: *const u8,
    payoff_date_len: usize,
    convention_json_ptr: *const u8,
    convention_json_len: usize,
    rounding_mode_json_ptr: *const u8,
    rounding_mode_json_len: usize,
    unpaid_fees_cents: i64,
    has_annual_rate_pct: u8,
    annual_rate_pct: f64,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let last_s = read_utf8_arg(
            last_payment_date_ptr,
            last_payment_date_len,
            "last_payment_date",
        )?;
        let payoff_s = read_utf8_arg(payoff_date_ptr, payoff_date_len, "payoff_date")?;
        let conv_s = read_utf8_arg(convention_json_ptr, convention_json_len, "convention_json")?;
        let mode_s = read_utf8_arg(
            rounding_mode_json_ptr,
            rounding_mode_json_len,
            "rounding_mode_json",
        )?;
        let conv: DayCountConvention = parse_json!(conv_s)?;
        let mode: RoundingMode = parse_json!(mode_s)?;
        let rate_pct = optional_finite_f64(has_annual_rate_pct, annual_rate_pct, "annualRatePct")?;
        let out = calculate_payoff_quote_with_rate_pct(
            principal_cents,
            annual_rate_bps,
            rate_pct,
            last_s,
            payoff_s,
            conv,
            mode,
            unpaid_fees_cents,
        )
        .map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

// =============================================================================
// 6. Rounding Matrix, Lifecycle & Forensics (3 symbols)
// =============================================================================

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_compare_rounding_modes_json(
    input_decimal_ptr: *const u8,
    input_decimal_len: usize,
    decimals: u32,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let dec_s = read_utf8_arg(input_decimal_ptr, input_decimal_len, "input_decimal")?;
        let out = compare_all_rounding_modes(dec_s, decimals).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_simulate_rounding_lifecycle_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let input: RoundingSimulationInput = parse_json!(input_s)?;
        let out = simulate_rounding_lifecycle(&input).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn twinpencils_infer_rounding_policy_json(
    principal_cents: i64,
    annual_rate_bps: i64,
    term_months: u32,
    observed_interest_json_ptr: *const u8,
    observed_interest_json_len: usize,
    has_annual_rate_pct: u8,
    annual_rate_pct: f64,
    has_contract_payment_cents: u8,
    contract_payment_cents: i64,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let obs_s = read_utf8_arg(
            observed_interest_json_ptr,
            observed_interest_json_len,
            "observed_interest_json",
        )?;
        let obs: Vec<i64> = parse_json!(obs_s)?;
        let rate_pct = optional_finite_f64(has_annual_rate_pct, annual_rate_pct, "annualRatePct")?;
        let cp = if has_contract_payment_cents != 0 {
            Some(contract_payment_cents)
        } else {
            None
        };
        let out = infer_rounding_policy_with_options(
            principal_cents,
            annual_rate_bps,
            rate_pct,
            term_months,
            &obs,
            cp,
        )
        .map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

// =============================================================================
// 7. Payment Timing & Forensics (2 symbols)
// =============================================================================

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_evaluate_payment_timing_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let input: TimingEvaluationInput = parse_json!(input_s)?;
        let out = evaluate_payment_timing(&input).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_infer_payment_timing_json(
    input_ptr: *const u8,
    input_len: usize,
    observed_interest_cents: i64,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let input: TimingEvaluationInput = parse_json!(input_s)?;
        let out =
            infer_payment_timing_rule(&input, observed_interest_cents).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

// =============================================================================
// 8. Daily Simple Interest (DSI) Replay & 3-View Re-Amortization (2 symbols)
// =============================================================================

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_replay_dsi_loan_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let input: DsiInput = parse_json!(input_s)?;
        let out = replay_dsi_loan(&input).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_evaluate_dsi_three_view_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let input: DsiReamortInput = parse_json!(input_s)?;
        let out = evaluate_dsi_three_view(&input).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

// =============================================================================
// 9. Servicing, Certification & Analytics (9 symbols)
// =============================================================================

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_evaluate_servicing_loan_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let val = parse_json_value(input_s)?;
        let lid = loan_id_from_value(&val, "loan");
        let input: ServicingLoanInput =
            diagnose_json_value_error(&val, lid).map_err(FfiErr::invalid_json)?;
        let out = evaluate_servicing_loan(&input).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_certify_servicing_loan_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let val = parse_json_value(input_s)?;
        let lid = loan_id_from_value(&val, "loan");
        let input: ServicingLoanInput =
            diagnose_json_value_error(&val, lid).map_err(FfiErr::invalid_json)?;
        let out = certify_servicing_loan(&input).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_generate_payoff_schedule_json(
    input_ptr: *const u8,
    input_len: usize,
    from_date_ptr: *const u8,
    from_date_len: usize,
    through_date_ptr: *const u8,
    through_date_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let from_s = read_utf8_arg(from_date_ptr, from_date_len, "from_date")?;
        let through_s = read_utf8_arg(through_date_ptr, through_date_len, "through_date")?;
        let val = parse_json_value(input_s)?;
        let lid = loan_id_from_value(&val, "loan");
        let input: ServicingLoanInput =
            diagnose_json_value_error(&val, lid).map_err(FfiErr::invalid_json)?;
        let out = generate_payoff_schedule(&input, from_s, through_s).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_evaluate_servicing_portfolio_json(
    inputs_ptr: *const u8,
    inputs_len: usize,
    options_ptr: *const u8,
    options_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let inputs_s = read_utf8_arg(inputs_ptr, inputs_len, "inputs")?;
        let options_s = read_utf8_arg(options_ptr, options_len, "options")?;
        let vals: Vec<Value> = parse_json!(inputs_s)?;
        let opts: Option<ServicingPortfolioOptions> = {
            let trimmed = options_s.trim();
            if trimmed.is_empty() || trimmed == "null" {
                None
            } else {
                Some(parse_json!(trimmed)?)
            }
        };
        let out = evaluate_servicing_portfolio_values(&vals, opts.as_ref());
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_compare_interest_methods_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let out = compare_interest_methods_from_json(input_s).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_month_end_totals_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let val = parse_json_value(input_s)?;
        let input: MonthEndTotalsInput =
            diagnose_json_value_error(&val, "monthEndTotals").map_err(FfiErr::invalid_json)?;
        let out = month_end_totals(&input).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_month_end_portfolio_totals_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let input: MonthEndPortfolioTotalsInput = parse_json!(input_s)?;
        let out = month_end_portfolio_totals(&input).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_split_between_owners_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let input: SplitBetweenOwnersInput = parse_json!(input_s)?;
        let out = split_between_owners(&input).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_find_modification_terms_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let val = parse_json_value(input_s)?;
        let input: FindModificationTermsInput = diagnose_json_value_error(
            &val,
            "findModificationTerms",
        )
        .map_err(FfiErr::invalid_json)?;
        let out = find_modification_terms(&input).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

// =============================================================================
// 9b. Closed-End Extensions (3 additive symbols; ABI v1 compatible)
// =============================================================================

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_calculate_dated_apr_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let input: DatedAprInput = parse_json!(input_s)?;
        let out = calculate_dated_apr(&input).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_calculate_period_interest_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let input: PeriodInterestInput = parse_json!(input_s)?;
        let out = calculate_period_interest(&input).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_calculate_precomputed_rebate_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let input: PrecomputedRebateInput = parse_json!(input_s)?;
        let out = calculate_precomputed_rebate(&input).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

// =============================================================================
// 9c. Mortgage Servicing (5 additive symbols; ABI v1 compatible)
// =============================================================================

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_analyze_respa_escrow_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let input: RespaEscrowInput = parse_json!(input_s)?;
        let out = analyze_respa_escrow(&input).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_evaluate_pmi_schedule_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let input: PmiScheduleInput = parse_json!(input_s)?;
        let out = evaluate_pmi_schedule(&input).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_evaluate_arm_schedule_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let input: ArmScheduleInput = parse_json!(input_s)?;
        let out = evaluate_arm_schedule(&input).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_evaluate_buydown_schedule_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let input: BuydownScheduleInput = parse_json!(input_s)?;
        let out = evaluate_buydown_schedule(&input).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_certify_mortgage_servicing_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let input: MortgageCertificationInput = parse_json!(input_s)?;
        let out = certify_mortgage_servicing(&input).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

// =============================================================================
// 9d. Revolving Credit, Credit Cards & HELOCs (3 additive symbols; ABI v1 compatible)
// =============================================================================

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_evaluate_revolving_cycle_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let input: RevolvingCycleInput = parse_json!(input_s)?;
        let out = evaluate_revolving_cycle(&input).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_evaluate_heloc_schedule_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let input: HelocScheduleInput = parse_json!(input_s)?;
        let out = evaluate_heloc_schedule(&input).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_certify_revolving_account_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let input: RevolvingCertificationInput = parse_json!(input_s)?;
        let out = certify_revolving_account(&input).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

// =============================================================================
// 9e. Commercial Credit Facilities, MCA & ASC 842 / IFRS 16 Leasing (3 additive symbols)
// =============================================================================

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_evaluate_credit_facility_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let input: CreditFacilityInput = parse_json!(input_s)?;
        let out = evaluate_credit_facility(&input).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_evaluate_mca_factor_loan_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let input: McaFactorLoanInput = parse_json!(input_s)?;
        let out = evaluate_mca_factor_loan(&input).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

/// # Safety
/// Caller must uphold the `(ptr, len)` contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_evaluate_lease_schedule_json(
    input_ptr: *const u8,
    input_len: usize,
) -> TwinPencilsResult {
    ffi_guard(|| {
        let input_s = read_utf8_arg(input_ptr, input_len, "input")?;
        let input: LeaseScheduleInput = parse_json!(input_s)?;
        let out = evaluate_lease_schedule(&input).map_err(FfiErr::engine)?;
        to_json!(&out)
    })
}

// =============================================================================
// 10. Pointer-ABI Dispatch Helpers (2 additive symbols; ABI v1 compatible)
// =============================================================================

fn obj_req<'a>(obj: &'a serde_json::Map<String, Value>, key: &str) -> Result<&'a Value, FfiErr> {
    obj.get(key)
        .ok_or_else(|| FfiErr::invalid_json(format!("Missing required argument `{}`", key)))
}

fn obj_req_str<'a>(obj: &'a serde_json::Map<String, Value>, key: &str) -> Result<&'a str, FfiErr> {
    obj_req(obj, key)?
        .as_str()
        .ok_or_else(|| FfiErr::invalid_json(format!("Argument `{}` must be a string", key)))
}

fn obj_req_i64(obj: &serde_json::Map<String, Value>, key: &str) -> Result<i64, FfiErr> {
    obj_req(obj, key)?
        .as_i64()
        .ok_or_else(|| FfiErr::invalid_json(format!("Argument `{}` must be an integer (i64)", key)))
}

fn obj_opt_i64(obj: &serde_json::Map<String, Value>, key: &str) -> Result<Option<i64>, FfiErr> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_i64()
            .map(Some)
            .ok_or_else(|| FfiErr::invalid_json(format!("Argument `{}` must be an integer (i64) or null", key))),
    }
}

fn obj_req_u32(obj: &serde_json::Map<String, Value>, key: &str) -> Result<u32, FfiErr> {
    let n = obj_req(obj, key)?
        .as_u64()
        .ok_or_else(|| FfiErr::invalid_json(format!("Argument `{}` must be a non-negative integer (u32)", key)))?;
    u32::try_from(n)
        .map_err(|_| FfiErr::engine(format!("Argument `{}` out of u32 range", key)))
}

fn obj_opt_f64(obj: &serde_json::Map<String, Value>, key: &str) -> Result<Option<f64>, FfiErr> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let f = v
                .as_f64()
                .ok_or_else(|| FfiErr::invalid_json(format!("Argument `{}` must be a finite number or null", key)))?;
            if !f.is_finite() {
                return Err(FfiErr::engine(format!("Argument `{}` must be finite", key)));
            }
            Ok(Some(f))
        }
    }
}

macro_rules! parse_val {
    ($v:expr) => {
        serde_json::from_value($v.clone()).map_err(FfiErr::invalid_json)
    };
}

fn dispatch_op_json(op: &str, args: &Value) -> Result<String, FfiErr> {
    let empty_map = serde_json::Map::new();
    let obj = match args {
        Value::Object(m) => m,
        Value::Null if op == "core_version" => &empty_map,
        _ => {
            return Err(FfiErr::invalid_json(
                "args_json must be a JSON object",
            ))
        }
    };

    match op {
        "core_version" => Ok(format!("twinpencils-core {} (Rust/FFI)", env!("CARGO_PKG_VERSION"))),
        "calculate_fixed_monthly_json" => {
            let req = obj_req(obj, "request")?;
            to_json!(&calculate_fixed_monthly_value(req))
        }
        "calculate_loan_schedule_json" => {
            let start_s = obj_req_str(obj, "startDate")?;
            let start = Ymd::parse(start_s).ok_or_else(|| FfiErr::engine("Invalid startDate"))?;
            let p = obj_req_i64(obj, "principalCents")?;
            let bps = obj_req_i64(obj, "annualRateBps")?;
            let term = obj_req_u32(obj, "termMonths")?;
            let rate_pct = obj_opt_f64(obj, "annualRatePct")?;
            let sched = try_build_fixed_monthly_schedule_with_rate_pct(start, p, bps, rate_pct, term)
                .map_err(FfiErr::engine)?;
            to_json!(&sched)
        }
        "validate_transaction_log_json" => {
            let log = obj_req(obj, "log")?;
            let catalog = obj_req(obj, "catalog")?;
            to_json!(&validate_transaction_log(log, catalog))
        }
        "verify_loan_json" => {
            let case = obj_req(obj, "case")?;
            let as_of = obj_req_str(obj, "asOf")?;
            let out = verify_loan_value(case, as_of).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "verify_portfolio_json" => {
            let cases: Vec<Value> = parse_val!(obj_req(obj, "cases")?)?;
            let as_of = obj_req_str(obj, "asOf")?;
            let out = verify_portfolio_values(&cases, as_of).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "explain_loan_differences_json" => {
            let case = obj_req(obj, "case")?;
            let as_of = obj_req_str(obj, "asOf")?;
            let out = explain_loan_differences_value(case, as_of).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "explain_portfolio_differences_json" => {
            let cases: Vec<Value> = parse_val!(obj_req(obj, "cases")?)?;
            let as_of = obj_req_str(obj, "asOf")?;
            let out = explain_portfolio_differences_values(&cases, as_of).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "replay_fee_ledger_json" => {
            let input: FeeLedgerInput = parse_val!(obj_req(obj, "input")?)?;
            to_json!(&replay_fee_ledger(&input))
        }
        "compare_fee_ledger_json" => {
            let result = obj_req(obj, "result")?;
            let statement: Option<ServicerFeeStatement> = match obj.get("statement") {
                None | Some(Value::Null) => None,
                Some(v) => Some(parse_val!(v)?),
            };
            to_json!(&compare_fee_ledger(result, statement.as_ref()))
        }
        "compare_calendars_json" => {
            let start_s = obj_req_str(obj, "startDate")?;
            let end_s = obj_req_str(obj, "endDate")?;
            let p = obj_req_i64(obj, "principalCents")?;
            let bps = obj_req_i64(obj, "annualRateBps")?;
            let mode: RoundingMode = match obj.get("roundingMode") {
                None | Some(Value::Null) => RoundingMode::RoundHalfUp,
                Some(v) => parse_val!(v)?,
            };
            let rate_pct = obj_opt_f64(obj, "annualRatePct")?;
            let out = compare_calendars_with_rate_pct(start_s, end_s, p, bps, rate_pct, mode)
                .map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "check_calendar_additivity_json" => {
            let s = obj_req_str(obj, "startDate")?;
            let m = obj_req_str(obj, "midDate")?;
            let e = obj_req_str(obj, "endDate")?;
            let out = check_calendar_additivity(s, m, e).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "calculate_payoff_quote_json" => {
            let p = obj_req_i64(obj, "principalCents")?;
            let bps = obj_req_i64(obj, "annualRateBps")?;
            let lp = obj_req_str(obj, "lastPaymentDate")?;
            let po = obj_req_str(obj, "payoffDate")?;
            let conv: DayCountConvention = match obj.get("convention") {
                None | Some(Value::Null) => DayCountConvention::Actual365,
                Some(v) => parse_val!(v)?,
            };
            let mode: RoundingMode = match obj.get("roundingMode") {
                None | Some(Value::Null) => RoundingMode::RoundHalfUp,
                Some(v) => parse_val!(v)?,
            };
            let fees = obj_opt_i64(obj, "unpaidFeesCents")?.unwrap_or(0);
            let rate_pct = obj_opt_f64(obj, "annualRatePct")?;
            let out = calculate_payoff_quote_with_rate_pct(p, bps, rate_pct, lp, po, conv, mode, fees)
                .map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "compare_rounding_modes_json" => {
            let dec = obj_req_str(obj, "inputDecimal")?;
            let decimals = match obj.get("decimals") {
                None | Some(Value::Null) => 2,
                Some(_) => obj_req_u32(obj, "decimals")?,
            };
            let out = compare_all_rounding_modes(dec, decimals).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "simulate_rounding_lifecycle_json" => {
            let input: RoundingSimulationInput = parse_val!(obj_req(obj, "input")?)?;
            let out = simulate_rounding_lifecycle(&input).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "infer_rounding_policy_json" => {
            let p = obj_req_i64(obj, "principalCents")?;
            let bps = obj_req_i64(obj, "annualRateBps")?;
            let term = obj_req_u32(obj, "termMonths")?;
            let obs: Vec<i64> = parse_val!(obj_req(obj, "observedInterestCents")?)?;
            let rate_pct = obj_opt_f64(obj, "annualRatePct")?;
            let cp = obj_opt_i64(obj, "contractPaymentCents")?;
            let out = infer_rounding_policy_with_options(p, bps, rate_pct, term, &obs, cp)
                .map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "evaluate_payment_timing_json" => {
            let input: TimingEvaluationInput = parse_val!(obj_req(obj, "input")?)?;
            let out = evaluate_payment_timing(&input).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "infer_payment_timing_json" => {
            let input: TimingEvaluationInput = parse_val!(obj_req(obj, "input")?)?;
            let obs = obj_req_i64(obj, "observedInterestCents")?;
            let out = infer_payment_timing_rule(&input, obs).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "replay_dsi_loan_json" => {
            let input: DsiInput = parse_val!(obj_req(obj, "input")?)?;
            let out = replay_dsi_loan(&input).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "evaluate_dsi_three_view_json" => {
            let input: DsiReamortInput = parse_val!(obj_req(obj, "input")?)?;
            let out = evaluate_dsi_three_view(&input).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "evaluate_servicing_loan_json" => {
            let val = obj_req(obj, "input")?;
            let lid = loan_id_from_value(val, "loan");
            let input: ServicingLoanInput =
                diagnose_json_value_error(val, lid).map_err(FfiErr::invalid_json)?;
            let out = evaluate_servicing_loan(&input).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "certify_servicing_loan_json" => {
            let val = obj_req(obj, "input")?;
            let lid = loan_id_from_value(val, "loan");
            let input: ServicingLoanInput =
                diagnose_json_value_error(val, lid).map_err(FfiErr::invalid_json)?;
            let out = certify_servicing_loan(&input).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "generate_payoff_schedule_json" => {
            let val = obj_req(obj, "input")?;
            let from_s = obj_req_str(obj, "fromDate")?;
            let through_s = obj_req_str(obj, "throughDate")?;
            let lid = loan_id_from_value(val, "loan");
            let input: ServicingLoanInput =
                diagnose_json_value_error(val, lid).map_err(FfiErr::invalid_json)?;
            let out = generate_payoff_schedule(&input, from_s, through_s).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "evaluate_servicing_portfolio_json" => {
            let vals: Vec<Value> = parse_val!(obj_req(obj, "inputs")?)?;
            let opts: Option<ServicingPortfolioOptions> = match obj.get("options") {
                None | Some(Value::Null) => None,
                Some(v) => Some(parse_val!(v)?),
            };
            to_json!(&evaluate_servicing_portfolio_values(&vals, opts.as_ref()))
        }
        "compare_interest_methods_json" => {
            let input_val = obj_req(obj, "input")?;
            let input_s = serde_json::to_string(input_val).map_err(FfiErr::invalid_json)?;
            let out = compare_interest_methods_from_json(&input_s).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "month_end_totals_json" => {
            let val = obj_req(obj, "input")?;
            let input: MonthEndTotalsInput =
                diagnose_json_value_error(val, "monthEndTotals").map_err(FfiErr::invalid_json)?;
            let out = month_end_totals(&input).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "month_end_portfolio_totals_json" => {
            let input: MonthEndPortfolioTotalsInput = parse_val!(obj_req(obj, "input")?)?;
            let out = month_end_portfolio_totals(&input).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "split_between_owners_json" => {
            let input: SplitBetweenOwnersInput = parse_val!(obj_req(obj, "input")?)?;
            let out = split_between_owners(&input).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "find_modification_terms_json" => {
            let val = obj_req(obj, "input")?;
            let input: FindModificationTermsInput =
                diagnose_json_value_error(val, "findModificationTerms").map_err(FfiErr::invalid_json)?;
            let out = find_modification_terms(&input).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "calculate_dated_apr_json" => {
            let input: DatedAprInput = parse_val!(obj_req(obj, "input")?)?;
            let out = calculate_dated_apr(&input).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "calculate_period_interest_json" => {
            let input: PeriodInterestInput = parse_val!(obj_req(obj, "input")?)?;
            let out = calculate_period_interest(&input).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "calculate_precomputed_rebate_json" => {
            let input: PrecomputedRebateInput = parse_val!(obj_req(obj, "input")?)?;
            let out = calculate_precomputed_rebate(&input).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "analyze_respa_escrow_json" => {
            let input: RespaEscrowInput = parse_val!(obj_req(obj, "input")?)?;
            let out = analyze_respa_escrow(&input).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "evaluate_pmi_schedule_json" => {
            let input: PmiScheduleInput = parse_val!(obj_req(obj, "input")?)?;
            let out = evaluate_pmi_schedule(&input).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "evaluate_arm_schedule_json" => {
            let input: ArmScheduleInput = parse_val!(obj_req(obj, "input")?)?;
            let out = evaluate_arm_schedule(&input).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "evaluate_buydown_schedule_json" => {
            let input: BuydownScheduleInput = parse_val!(obj_req(obj, "input")?)?;
            let out = evaluate_buydown_schedule(&input).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "certify_mortgage_servicing_json" => {
            let input: MortgageCertificationInput = parse_val!(obj_req(obj, "input")?)?;
            let out = certify_mortgage_servicing(&input).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "evaluate_revolving_cycle_json" => {
            let input: RevolvingCycleInput = parse_val!(obj_req(obj, "input")?)?;
            let out = evaluate_revolving_cycle(&input).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "evaluate_heloc_schedule_json" => {
            let input: HelocScheduleInput = parse_val!(obj_req(obj, "input")?)?;
            let out = evaluate_heloc_schedule(&input).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "certify_revolving_account_json" => {
            let input: RevolvingCertificationInput = parse_val!(obj_req(obj, "input")?)?;
            let out = certify_revolving_account(&input).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "evaluate_credit_facility_json" => {
            let input: CreditFacilityInput = parse_val!(obj_req(obj, "input")?)?;
            let out = evaluate_credit_facility(&input).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "evaluate_mca_factor_loan_json" => {
            let input: McaFactorLoanInput = parse_val!(obj_req(obj, "input")?)?;
            let out = evaluate_mca_factor_loan(&input).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        "evaluate_lease_schedule_json" => {
            let input: LeaseScheduleInput = parse_val!(obj_req(obj, "input")?)?;
            let out = evaluate_lease_schedule(&input).map_err(FfiErr::engine)?;
            to_json!(&out)
        }
        _ => Err(FfiErr::engine(format!("Unknown twinpencils_call_json operation `{}`", op))),
    }
}

/// Pointer-ABI dispatcher for dynamic-language FFIs (Ruby Fiddle, Perl FFI::Platypus, PHP ext-ffi).
/// Writes the resulting `TwinPencilsResult` into `*out_result` and returns `out_result->status`.
///
/// # Safety
/// `out_result` must either be NULL (returns `TWINPENCILS_ERR_NULL_POINTER`) or point to a valid,
/// properly aligned, writable `TwinPencilsResult`. String arguments must uphold the `(ptr, len)`
/// contract documented in `twinpencils_ffi.h`.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_call_json(
    op_ptr: *const u8,
    op_len: usize,
    args_json_ptr: *const u8,
    args_json_len: usize,
    out_result: *mut TwinPencilsResult,
) -> i32 {
    if out_result.is_null() {
        return TWINPENCILS_ERR_NULL_POINTER;
    }
    let res = ffi_guard(|| {
        let op = read_utf8_arg(op_ptr, op_len, "op")?;
        let args_s = read_utf8_arg(args_json_ptr, args_json_len, "args_json")?;
        let args: Value = if args_s.trim().is_empty() {
            Value::Object(serde_json::Map::new())
        } else {
            parse_json_value(args_s)?
        };
        dispatch_op_json(op, &args)
    });
    let status = res.status;
    ptr::write(out_result, res);
    status
}

/// Frees buffers owned by `*result` and zeroes all fields. Safe no-op if `result` is NULL.
///
/// # Safety
/// When non-NULL, `result` must point to a valid, writable `TwinPencilsResult` whose `data` and
/// `error` fields are either NULL or unfreed allocations previously produced by this library.
#[no_mangle]
pub unsafe extern "C" fn twinpencils_result_clear(result: *mut TwinPencilsResult) {
    if result.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let owned = ptr::read(result);
        twinpencils_result_free(owned);
        ptr::write(
            result,
            TwinPencilsResult {
                status: 0,
                data: ptr::null_mut(),
                data_len: 0,
                error: ptr::null_mut(),
                error_len: 0,
            },
        );
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;
    use std::thread;

    fn take_ok(res: TwinPencilsResult) -> String {
        assert_eq!(
            res.status,
            TWINPENCILS_OK,
            "expected OK, got status {} err {:?}",
            res.status,
            unsafe {
                if res.error.is_null() {
                    ""
                } else {
                    CStr::from_ptr(res.error).to_str().unwrap_or("<non-utf8>")
                }
            }
        );
        assert!(!res.data.is_null());
        assert!(res.error.is_null());
        let s = unsafe { CStr::from_ptr(res.data).to_str().unwrap().to_string() };
        assert_eq!(s.len(), res.data_len);
        unsafe { twinpencils_result_free(res) };
        s
    }

    fn take_err(res: TwinPencilsResult, expected_status: i32) -> String {
        assert_eq!(res.status, expected_status);
        assert!(res.data.is_null());
        assert!(!res.error.is_null());
        let s = unsafe { CStr::from_ptr(res.error).to_str().unwrap().to_string() };
        assert_eq!(s.len(), res.error_len);
        unsafe { twinpencils_result_free(res) };
        s
    }

    #[test]
    fn metadata_and_lifecycle_work() {
        assert_eq!(twinpencils_abi_version(), 1);
        assert_eq!(twinpencils_max_monetary_cents(), MAX_MONETARY_CENTS);
        let ver = take_ok(twinpencils_core_version());
        assert!(ver.contains(env!("CARGO_PKG_VERSION")));
        assert!(ver.contains("Rust/FFI"));
        unsafe {
            twinpencils_result_free(TwinPencilsResult {
                status: 0,
                data: ptr::null_mut(),
                data_len: 0,
                error: ptr::null_mut(),
                error_len: 0,
            });
        }
    }

    #[test]
    fn input_validation_guards_fail_closed() {
        unsafe {
            take_err(
                twinpencils_calculate_fixed_monthly_json(ptr::null(), 5),
                TWINPENCILS_ERR_NULL_POINTER,
            );
            take_err(
                twinpencils_calculate_fixed_monthly_json(b"{\"a\":\0}".as_ptr(), 7),
                TWINPENCILS_ERR_INVALID_UTF8,
            );
            take_err(
                twinpencils_calculate_fixed_monthly_json([0xffu8, 0xfe].as_ptr(), 2),
                TWINPENCILS_ERR_INVALID_UTF8,
            );
            take_err(
                twinpencils_calculate_fixed_monthly_json(b"{bad".as_ptr(), 4),
                TWINPENCILS_ERR_INVALID_JSON,
            );
            take_err(
                twinpencils_calculate_fixed_monthly_json(ptr::null(), MAX_FFI_INPUT_BYTES + 1),
                TWINPENCILS_ERR_ENGINE,
            );
            // Non-finite optional f64 rejected
            take_err(
                twinpencils_calculate_loan_schedule_json(
                    b"2025-01-01".as_ptr(),
                    10,
                    1_200_000,
                    1_200,
                    12,
                    1,
                    f64::NAN,
                ),
                TWINPENCILS_ERR_ENGINE,
            );
            take_err(
                twinpencils_calculate_loan_schedule_json(
                    b"2025-01-01".as_ptr(),
                    10,
                    1_200_000,
                    1_200,
                    12,
                    1,
                    f64::INFINITY,
                ),
                TWINPENCILS_ERR_ENGINE,
            );
            // Monetary overflow boundary rejected
            take_err(
                twinpencils_calculate_loan_schedule_json(
                    b"2025-01-01".as_ptr(),
                    10,
                    MAX_MONETARY_CENTS + 1,
                    1_200,
                    12,
                    0,
                    0.0,
                ),
                TWINPENCILS_ERR_ENGINE,
            );
        }
    }

    #[test]
    fn core_and_servicing_endpoints_match_v016() {
        let sched_json = unsafe {
            take_ok(twinpencils_calculate_loan_schedule_json(
                b"2025-01-01".as_ptr(),
                10,
                1_200_000,
                1_200,
                12,
                0,
                0.0,
            ))
        };
        let sched: Value = serde_json::from_str(&sched_json).unwrap();
        assert_eq!(sched["regularPaymentCents"], 106_619);

        let quote_json = unsafe {
            take_ok(twinpencils_calculate_payoff_quote_json(
                1_000_000,
                1_200,
                b"2025-01-01".as_ptr(),
                10,
                b"2025-01-16".as_ptr(),
                10,
                b"\"ACTUAL_365\"".as_ptr(),
                12,
                b"\"ROUND_HALF_UP\"".as_ptr(),
                15,
                0,
                0,
                0.0,
            ))
        };
        let quote: Value = serde_json::from_str(&quote_json).unwrap();
        assert_eq!(quote["principalCents"], 1_000_000);

        let add_json = unsafe {
            take_ok(twinpencils_check_calendar_additivity_json(
                b"2025-01-01".as_ptr(),
                10,
                b"2025-02-15".as_ptr(),
                10,
                b"2025-04-01".as_ptr(),
                10,
            ))
        };
        let add: Value = serde_json::from_str(&add_json).unwrap();
        assert!(add.is_array() || add.is_object());

        let rnd_json = unsafe {
            take_ok(twinpencils_compare_rounding_modes_json(
                b"12.345".as_ptr(),
                6,
                2,
            ))
        };
        let rnd: Value = serde_json::from_str(&rnd_json).unwrap();
        assert!(rnd.is_array() || rnd.is_object());

        let loan = r#"{
            "id": "ffi-test-1",
            "name": "FFI Test Loan",
            "billingModel": "DAILY_SIMPLE_INTEREST",
            "allocationStrategy": "FIFO",
            "convention": "ACTUAL_365",
            "roundingMode": "ROUND_HALF_UP",
            "paymentFrequency": "MONTHLY",
            "startDate": "2025-01-01",
            "snapshotDate": "2025-03-01",
            "principalCents": 1000000,
            "annualRateBps": 1200,
            "termMonths": 12,
            "deposits": [
                { "id": "d1", "effectiveDate": "2025-02-01", "amountCents": 88849 }
            ]
        }"#;
        let eval_json = unsafe {
            take_ok(twinpencils_evaluate_servicing_loan_json(
                loan.as_ptr(),
                loan.len(),
            ))
        };
        let eval: Value = serde_json::from_str(&eval_json).unwrap();
        assert_eq!(eval["loanId"], "ffi-test-1");

        let cert_json = unsafe {
            take_ok(twinpencils_certify_servicing_loan_json(
                loan.as_ptr(),
                loan.len(),
            ))
        };
        let cert: Value = serde_json::from_str(&cert_json).unwrap();
        assert_eq!(cert["status"], "CERTIFIED");
        assert_eq!(cert["invariants"].as_array().unwrap().len(), 7);

        let payoff_json = unsafe {
            take_ok(twinpencils_generate_payoff_schedule_json(
                loan.as_ptr(),
                loan.len(),
                b"2025-03-01".as_ptr(),
                10,
                b"2025-03-05".as_ptr(),
                10,
            ))
        };
        let payoff: Value = serde_json::from_str(&payoff_json).unwrap();
        assert_eq!(payoff["days"].as_array().unwrap().len(), 5);

        let port_input = format!("[{}]", loan);
        let port_json = unsafe {
            take_ok(twinpencils_evaluate_servicing_portfolio_json(
                port_input.as_ptr(),
                port_input.len(),
                ptr::null(),
                0,
            ))
        };
        let port: Value = serde_json::from_str(&port_json).unwrap();
        assert_eq!(port["items"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn thread_safety_concurrent_calls() {
        let handles: Vec<_> = (0..8)
            .map(|i| {
                thread::spawn(move || {
                    for _ in 0..20 {
                        let json = unsafe {
                            take_ok(twinpencils_calculate_loan_schedule_json(
                                b"2025-01-01".as_ptr(),
                                10,
                                1_200_000 + i * 100,
                                1_200,
                                12,
                                0,
                                0.0,
                            ))
                        };
                        let v: Value = serde_json::from_str(&json).unwrap();
                        assert!(v["regularPaymentCents"].as_i64().unwrap() > 100_000);
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
    }

    #[test]
    fn pointer_abi_dispatch_and_clear_work() {
        unsafe {
            assert_eq!(
                twinpencils_call_json(b"core_version".as_ptr(), 12, ptr::null(), 0, ptr::null_mut()),
                TWINPENCILS_ERR_NULL_POINTER
            );
            twinpencils_result_clear(ptr::null_mut());

            let mut out = TwinPencilsResult {
                status: 0,
                data: ptr::null_mut(),
                data_len: 0,
                error: ptr::null_mut(),
                error_len: 0,
            };
            assert_eq!(
                twinpencils_call_json(b"core_version".as_ptr(), 12, ptr::null(), 0, &mut out),
                TWINPENCILS_OK
            );
            let ver = CStr::from_ptr(out.data).to_str().unwrap().to_string();
            assert!(ver.contains("Rust/FFI"));
            twinpencils_result_clear(&mut out);
            assert!(out.data.is_null() && out.error.is_null() && out.status == 0);

            let args = r#"{"startDate":"2025-01-01","principalCents":1200000,"annualRateBps":1200,"termMonths":12}"#;
            assert_eq!(
                twinpencils_call_json(
                    b"calculate_loan_schedule_json".as_ptr(),
                    28,
                    args.as_ptr(),
                    args.len(),
                    &mut out
                ),
                TWINPENCILS_OK
            );
            let v: Value = serde_json::from_str(CStr::from_ptr(out.data).to_str().unwrap()).unwrap();
            assert_eq!(v["regularPaymentCents"], 106_619);
            twinpencils_result_clear(&mut out);

            assert_eq!(
                twinpencils_call_json(b"unknown_op".as_ptr(), 10, ptr::null(), 0, &mut out),
                TWINPENCILS_ERR_ENGINE
            );
            assert!(out.data.is_null() && !out.error.is_null());
            twinpencils_result_clear(&mut out);
        }
    }
}
