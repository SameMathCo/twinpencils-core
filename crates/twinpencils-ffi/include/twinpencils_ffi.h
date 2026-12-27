/*
 * TwinPencils Core — Hardened C ABI (v1)
 *
 * Licensed under the Apache License, Version 2.0 (see LICENSE, NOTICE, THIRD_PARTY_NOTICES.md).
 *
 * Memory & Thread-Safety Contract:
 * - Every function is stateless and thread-safe (zero global mutable state).
 * - Every string input takes an explicit UTF-8 byte pointer and byte length `(ptr, len)`.
 *   * `ptr == NULL && len > 0` returns `TWINPENCILS_ERR_NULL_POINTER`.
 *   * `len > 67108864` (64 MiB) returns `TWINPENCILS_ERR_ENGINE`.
 *   * `len == 0` is treated as an empty string even if `ptr == NULL`.
 *   * Invalid UTF-8 or embedded NUL bytes (`0x00`) return `TWINPENCILS_ERR_INVALID_UTF8`.
 * - Optional `double` / `int64_t` arguments use explicit `uint8_t has_*` flags (0 = absent).
 *   * When `has_* != 0`, non-finite `double` values (`NaN`, `±Infinity`) return `TWINPENCILS_ERR_ENGINE`.
 * - Every function returning `TwinPencilsResult` transfers ownership of `data` / `error`
 *   heap buffers to the caller. ALWAYS release every result with `twinpencils_result_free(res)`.
 * - Panics are caught at the FFI boundary (`TWINPENCILS_ERR_INTERNAL_PANIC`) and never unwind into C.
 */

#ifndef TWINPENCILS_FFI_H
#define TWINPENCILS_FFI_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define TWINPENCILS_FFI_ABI_VERSION 1u

typedef enum TwinPencilsStatus {
    TWINPENCILS_OK = 0,
    TWINPENCILS_ERR_NULL_POINTER = 1,
    TWINPENCILS_ERR_INVALID_UTF8 = 2,
    TWINPENCILS_ERR_INVALID_JSON = 3,
    TWINPENCILS_ERR_ENGINE = 4,
    TWINPENCILS_ERR_INTERNAL_PANIC = 5
} TwinPencilsStatus;

typedef struct TwinPencilsResult {
    int32_t status;    /* TwinPencilsStatus (0 == TWINPENCILS_OK) */
    char   *data;      /* NUL-terminated UTF-8 payload on OK, else NULL */
    size_t  data_len;  /* Byte length of data excluding trailing NUL */
    char   *error;     /* NUL-terminated UTF-8 error message on error, else NULL */
    size_t  error_len; /* Byte length of error excluding trailing NUL */
} TwinPencilsResult;

/* Metadata & Lifecycle (3 symbols) */
uint32_t twinpencils_abi_version(void);
int64_t  twinpencils_max_monetary_cents(void);
void     twinpencils_result_free(TwinPencilsResult result);

/* 1. Version & Fixed Monthly Contract / General Schedule (3 symbols) */
TwinPencilsResult twinpencils_core_version(void);
TwinPencilsResult twinpencils_calculate_fixed_monthly_json(
    const uint8_t *request_ptr, size_t request_len
);
TwinPencilsResult twinpencils_calculate_loan_schedule_json(
    const uint8_t *start_date_ptr, size_t start_date_len,
    int64_t principal_cents,
    int64_t annual_rate_bps,
    uint32_t term_months,
    uint8_t has_annual_rate_pct,
    double annual_rate_pct
);

/* 2. Transaction Log Conformance (1 symbol) */
TwinPencilsResult twinpencils_validate_transaction_log_json(
    const uint8_t *log_ptr, size_t log_len,
    const uint8_t *catalog_ptr, size_t catalog_len
);

/* 3. Verification & Difference Explanation (4 symbols) */
TwinPencilsResult twinpencils_verify_loan_json(
    const uint8_t *case_ptr, size_t case_len,
    const uint8_t *as_of_ptr, size_t as_of_len
);
TwinPencilsResult twinpencils_verify_portfolio_json(
    const uint8_t *cases_ptr, size_t cases_len,
    const uint8_t *as_of_ptr, size_t as_of_len
);
TwinPencilsResult twinpencils_explain_loan_differences_json(
    const uint8_t *case_ptr, size_t case_len,
    const uint8_t *as_of_ptr, size_t as_of_len
);
TwinPencilsResult twinpencils_explain_portfolio_differences_json(
    const uint8_t *cases_ptr, size_t cases_len,
    const uint8_t *as_of_ptr, size_t as_of_len
);

/* 4. Fee Ledger Replay & Comparison (2 symbols) */
TwinPencilsResult twinpencils_replay_fee_ledger_json(
    const uint8_t *input_ptr, size_t input_len
);
TwinPencilsResult twinpencils_compare_fee_ledger_json(
    const uint8_t *result_ptr, size_t result_len,
    const uint8_t *statement_ptr, size_t statement_len /* NULL/0 for no statement */
);

/* 5. Day-Count Calendars & Payoff Quotes (3 symbols) */
TwinPencilsResult twinpencils_compare_calendars_json(
    const uint8_t *start_date_ptr, size_t start_date_len,
    const uint8_t *end_date_ptr, size_t end_date_len,
    int64_t principal_cents,
    int64_t annual_rate_bps,
    const uint8_t *rounding_mode_json_ptr, size_t rounding_mode_json_len,
    uint8_t has_annual_rate_pct,
    double annual_rate_pct
);
TwinPencilsResult twinpencils_check_calendar_additivity_json(
    const uint8_t *start_date_ptr, size_t start_date_len,
    const uint8_t *mid_date_ptr, size_t mid_date_len,
    const uint8_t *end_date_ptr, size_t end_date_len
);
TwinPencilsResult twinpencils_calculate_payoff_quote_json(
    int64_t principal_cents,
    int64_t annual_rate_bps,
    const uint8_t *last_payment_date_ptr, size_t last_payment_date_len,
    const uint8_t *payoff_date_ptr, size_t payoff_date_len,
    const uint8_t *convention_json_ptr, size_t convention_json_len,
    const uint8_t *rounding_mode_json_ptr, size_t rounding_mode_json_len,
    int64_t unpaid_fees_cents,
    uint8_t has_annual_rate_pct,
    double annual_rate_pct
);

/* 6. Rounding Matrix, Lifecycle & Forensics (3 symbols) */
TwinPencilsResult twinpencils_compare_rounding_modes_json(
    const uint8_t *input_decimal_ptr, size_t input_decimal_len,
    uint32_t decimals
);
TwinPencilsResult twinpencils_simulate_rounding_lifecycle_json(
    const uint8_t *input_ptr, size_t input_len
);
TwinPencilsResult twinpencils_infer_rounding_policy_json(
    int64_t principal_cents,
    int64_t annual_rate_bps,
    uint32_t term_months,
    const uint8_t *observed_interest_json_ptr, size_t observed_interest_json_len,
    uint8_t has_annual_rate_pct,
    double annual_rate_pct,
    uint8_t has_contract_payment_cents,
    int64_t contract_payment_cents
);

/* 7. Payment Timing & Forensics (2 symbols) */
TwinPencilsResult twinpencils_evaluate_payment_timing_json(
    const uint8_t *input_ptr, size_t input_len
);
TwinPencilsResult twinpencils_infer_payment_timing_json(
    const uint8_t *input_ptr, size_t input_len,
    int64_t observed_interest_cents
);

/* 8. Daily Simple Interest (DSI) Replay & 3-View Re-Amortization (2 symbols) */
TwinPencilsResult twinpencils_replay_dsi_loan_json(
    const uint8_t *input_ptr, size_t input_len
);
TwinPencilsResult twinpencils_evaluate_dsi_three_view_json(
    const uint8_t *input_ptr, size_t input_len
);

/* 9. Servicing, Certification & Analytics (9 symbols) */
TwinPencilsResult twinpencils_evaluate_servicing_loan_json(
    const uint8_t *input_ptr, size_t input_len
);
TwinPencilsResult twinpencils_certify_servicing_loan_json(
    const uint8_t *input_ptr, size_t input_len
);
TwinPencilsResult twinpencils_generate_payoff_schedule_json(
    const uint8_t *input_ptr, size_t input_len,
    const uint8_t *from_date_ptr, size_t from_date_len,
    const uint8_t *through_date_ptr, size_t through_date_len
);
TwinPencilsResult twinpencils_evaluate_servicing_portfolio_json(
    const uint8_t *inputs_ptr, size_t inputs_len,
    const uint8_t *options_ptr, size_t options_len /* NULL/0 for no options */
);
TwinPencilsResult twinpencils_compare_interest_methods_json(
    const uint8_t *input_ptr, size_t input_len
);
TwinPencilsResult twinpencils_month_end_totals_json(
    const uint8_t *input_ptr, size_t input_len
);
TwinPencilsResult twinpencils_month_end_portfolio_totals_json(
    const uint8_t *input_ptr, size_t input_len
);
TwinPencilsResult twinpencils_split_between_owners_json(
    const uint8_t *input_ptr, size_t input_len
);
TwinPencilsResult twinpencils_find_modification_terms_json(
    const uint8_t *input_ptr, size_t input_len
);

/* 9b. Closed-End Extensions (3 additive symbols; ABI v1 compatible) */
TwinPencilsResult twinpencils_calculate_dated_apr_json(
    const uint8_t *input_ptr, size_t input_len
);
TwinPencilsResult twinpencils_calculate_period_interest_json(
    const uint8_t *input_ptr, size_t input_len
);
TwinPencilsResult twinpencils_calculate_precomputed_rebate_json(
    const uint8_t *input_ptr, size_t input_len
);

/* 9c. Mortgage Servicing (5 additive symbols; ABI v1 compatible) */
TwinPencilsResult twinpencils_analyze_respa_escrow_json(
    const uint8_t *input_ptr, size_t input_len
);
TwinPencilsResult twinpencils_evaluate_pmi_schedule_json(
    const uint8_t *input_ptr, size_t input_len
);
TwinPencilsResult twinpencils_evaluate_arm_schedule_json(
    const uint8_t *input_ptr, size_t input_len
);
TwinPencilsResult twinpencils_evaluate_buydown_schedule_json(
    const uint8_t *input_ptr, size_t input_len
);
TwinPencilsResult twinpencils_certify_mortgage_servicing_json(
    const uint8_t *input_ptr, size_t input_len
);

/* 9d. Revolving Credit, Credit Cards & HELOCs (3 additive symbols; ABI v1 compatible) */
TwinPencilsResult twinpencils_evaluate_revolving_cycle_json(
    const uint8_t *input_ptr, size_t input_len
);
TwinPencilsResult twinpencils_evaluate_heloc_schedule_json(
    const uint8_t *input_ptr, size_t input_len
);
TwinPencilsResult twinpencils_certify_revolving_account_json(
    const uint8_t *input_ptr, size_t input_len
);

/* 9e. Commercial Credit Facilities, MCA & ASC 842 / IFRS 16 Leasing (3 additive symbols; ABI v1 compatible) */
TwinPencilsResult twinpencils_evaluate_credit_facility_json(
    const uint8_t *input_ptr, size_t input_len
);
TwinPencilsResult twinpencils_evaluate_mca_factor_loan_json(
    const uint8_t *input_ptr, size_t input_len
);
TwinPencilsResult twinpencils_evaluate_lease_schedule_json(
    const uint8_t *input_ptr, size_t input_len
);

/* 10. Pointer-ABI Dispatch Helpers (2 additive symbols; ABI v1 compatible)
 * Intended for dynamic-language FFIs (Ruby Fiddle, Perl FFI::Platypus, PHP ext-ffi)
 * where passing struct pointers is more portable than returning structs by value.
 */
int32_t twinpencils_call_json(
    const uint8_t *op_ptr, size_t op_len,
    const uint8_t *args_json_ptr, size_t args_json_len,
    TwinPencilsResult *out_result
);
void twinpencils_result_clear(TwinPencilsResult *result);

#ifdef __cplusplus
}
#endif

#endif /* TWINPENCILS_FFI_H */
