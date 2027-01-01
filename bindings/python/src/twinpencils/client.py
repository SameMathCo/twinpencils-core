"""Public Python API wrapping all 43 TwinPencils Core v0.31.0 functions."""

from __future__ import annotations

import json
from typing import Any, List, Optional, Sequence, Union

from ._ffi import (
    consume_result,
    encode_json_arg,
    encode_optional_json_arg,
    encode_utf8,
    get_lib,
)

JsonLike = Union[str, dict, list, int, float, bool, None]


def abi_version() -> int:
    """Return the C ABI version implemented by libtwinpencils_ffi."""
    return int(get_lib().twinpencils_abi_version())


def max_monetary_cents() -> int:
    """Return the maximum supported monetary magnitude in cents."""
    return int(get_lib().twinpencils_max_monetary_cents())


# 1. Version, Fixed Monthly Contract & General Schedule (3)

def core_version() -> str:
    """Return the core engine version string."""
    lib = get_lib()
    return consume_result(lib, lib.twinpencils_core_version(), parse_json=False)


def calculate_fixed_monthly(request: JsonLike) -> Any:
    """Evaluate a fixed-monthly.v1 contract request."""
    lib = get_lib()
    req_b, req_n = encode_json_arg(request, "request")
    return consume_result(lib, lib.twinpencils_calculate_fixed_monthly_json(req_b, req_n))


def calculate_loan_schedule(
    start_date: str,
    principal_cents: int,
    annual_rate_bps: int,
    term_months: int,
    annual_rate_pct: Optional[float] = None,
) -> Any:
    """Build a fixed-monthly amortization schedule."""
    lib = get_lib()
    sd_b, sd_n = encode_utf8(start_date, "start_date")
    has_pct = 1 if annual_rate_pct is not None else 0
    pct_val = float(annual_rate_pct) if annual_rate_pct is not None else 0.0
    return consume_result(
        lib,
        lib.twinpencils_calculate_loan_schedule_json(
            sd_b, sd_n, int(principal_cents), int(annual_rate_bps), int(term_months), has_pct, pct_val
        ),
    )


# 2. Transaction Log Conformance (1)

def validate_transaction_log(log: JsonLike, catalog: JsonLike) -> Any:
    """Validate and evaluate a transaction-log.v1 event stream against a rules catalog."""
    lib = get_lib()
    log_b, log_n = encode_json_arg(log, "log")
    cat_b, cat_n = encode_json_arg(catalog, "catalog")
    return consume_result(
        lib, lib.twinpencils_validate_transaction_log_json(log_b, log_n, cat_b, cat_n)
    )


# 3. Verification & Difference Explanation (4)

def verify_loan(case: JsonLike, as_of: str) -> Any:
    """Verify a single loan case as of `as_of`."""
    lib = get_lib()
    c_b, c_n = encode_json_arg(case, "case")
    a_b, a_n = encode_utf8(as_of, "as_of")
    return consume_result(lib, lib.twinpencils_verify_loan_json(c_b, c_n, a_b, a_n))


def verify_portfolio(cases: Sequence[Any] | str, as_of: str) -> Any:
    """Verify a portfolio of loan cases as of `as_of`."""
    lib = get_lib()
    c_b, c_n = encode_json_arg(cases, "cases")
    a_b, a_n = encode_utf8(as_of, "as_of")
    return consume_result(lib, lib.twinpencils_verify_portfolio_json(c_b, c_n, a_b, a_n))


def explain_loan_differences(case: JsonLike, as_of: str) -> Any:
    """Explain differences for a single loan verification case."""
    lib = get_lib()
    c_b, c_n = encode_json_arg(case, "case")
    a_b, a_n = encode_utf8(as_of, "as_of")
    return consume_result(
        lib, lib.twinpencils_explain_loan_differences_json(c_b, c_n, a_b, a_n)
    )


def explain_portfolio_differences(cases: Sequence[Any] | str, as_of: str) -> Any:
    """Explain differences across a portfolio of loan verification cases."""
    lib = get_lib()
    c_b, c_n = encode_json_arg(cases, "cases")
    a_b, a_n = encode_utf8(as_of, "as_of")
    return consume_result(
        lib, lib.twinpencils_explain_portfolio_differences_json(c_b, c_n, a_b, a_n)
    )


# 4. Fee Ledger Replay & Comparison (2)

def replay_fee_ledger(ledger_input: JsonLike) -> Any:
    """Replay a fee-ledger.v1 input."""
    lib = get_lib()
    b, n = encode_json_arg(ledger_input, "input")
    return consume_result(lib, lib.twinpencils_replay_fee_ledger_json(b, n))


def compare_fee_ledger(result: JsonLike, statement: Optional[JsonLike] = None) -> Any:
    """Compare a fee ledger replay result against an optional servicer statement."""
    lib = get_lib()
    r_b, r_n = encode_json_arg(result, "result")
    s_b, s_n = encode_optional_json_arg(statement, "statement")
    return consume_result(lib, lib.twinpencils_compare_fee_ledger_json(r_b, r_n, s_b, s_n))


# 5. Day-Count Calendars & Payoff Quotes (3)

def compare_calendars(
    start_date: str,
    end_date: str,
    principal_cents: int,
    annual_rate_bps: int,
    rounding_mode: str = "ROUND_HALF_UP",
    annual_rate_pct: Optional[float] = None,
) -> Any:
    """Compare accrued interest across all supported day-count conventions."""
    lib = get_lib()
    sd_b, sd_n = encode_utf8(start_date, "start_date")
    ed_b, ed_n = encode_utf8(end_date, "end_date")
    rm_b, rm_n = encode_utf8(json.dumps(rounding_mode), "rounding_mode")
    has_pct = 1 if annual_rate_pct is not None else 0
    pct_val = float(annual_rate_pct) if annual_rate_pct is not None else 0.0
    return consume_result(
        lib,
        lib.twinpencils_compare_calendars_json(
            sd_b, sd_n, ed_b, ed_n, int(principal_cents), int(annual_rate_bps), rm_b, rm_n, has_pct, pct_val
        ),
    )


def check_calendar_additivity(start_date: str, mid_date: str, end_date: str) -> Any:
    """Check day-count additivity across [start, mid] + [mid, end] vs [start, end]."""
    lib = get_lib()
    s_b, s_n = encode_utf8(start_date, "start_date")
    m_b, m_n = encode_utf8(mid_date, "mid_date")
    e_b, e_n = encode_utf8(end_date, "end_date")
    return consume_result(
        lib, lib.twinpencils_check_calendar_additivity_json(s_b, s_n, m_b, m_n, e_b, e_n)
    )


def calculate_payoff_quote(
    principal_cents: int,
    annual_rate_bps: int,
    last_payment_date: str,
    payoff_date: str,
    convention: str = "ACTUAL_365",
    rounding_mode: str = "ROUND_HALF_UP",
    unpaid_fees_cents: int = 0,
    annual_rate_pct: Optional[float] = None,
) -> Any:
    """Calculate a payoff quote for a simple-interest loan."""
    lib = get_lib()
    lp_b, lp_n = encode_utf8(last_payment_date, "last_payment_date")
    po_b, po_n = encode_utf8(payoff_date, "payoff_date")
    cv_b, cv_n = encode_utf8(json.dumps(convention), "convention")
    rm_b, rm_n = encode_utf8(json.dumps(rounding_mode), "rounding_mode")
    has_pct = 1 if annual_rate_pct is not None else 0
    pct_val = float(annual_rate_pct) if annual_rate_pct is not None else 0.0
    return consume_result(
        lib,
        lib.twinpencils_calculate_payoff_quote_json(
            int(principal_cents),
            int(annual_rate_bps),
            lp_b,
            lp_n,
            po_b,
            po_n,
            cv_b,
            cv_n,
            rm_b,
            rm_n,
            int(unpaid_fees_cents),
            has_pct,
            pct_val,
        ),
    )


# 6. Rounding Matrix, Lifecycle & Forensics (3)

def compare_rounding_modes(input_decimal: str, decimals: int = 2) -> Any:
    """Compare all supported rounding modes on an exact decimal string."""
    lib = get_lib()
    b, n = encode_utf8(input_decimal, "input_decimal")
    return consume_result(lib, lib.twinpencils_compare_rounding_modes_json(b, n, int(decimals)))


def simulate_rounding_lifecycle(simulation_input: JsonLike) -> Any:
    """Simulate rounding-residue behavior over a loan lifecycle."""
    lib = get_lib()
    b, n = encode_json_arg(simulation_input, "input")
    return consume_result(lib, lib.twinpencils_simulate_rounding_lifecycle_json(b, n))


def infer_rounding_policy(
    principal_cents: int,
    annual_rate_bps: int,
    term_months: int,
    observed_interest_cents: Sequence[int] | str,
    annual_rate_pct: Optional[float] = None,
    contract_payment_cents: Optional[int] = None,
) -> Any:
    """Infer rounding policies matching observed monthly interest cents."""
    lib = get_lib()
    obs_b, obs_n = encode_json_arg(
        observed_interest_cents if isinstance(observed_interest_cents, str) else list(observed_interest_cents),
        "observed_interest_cents",
    )
    has_pct = 1 if annual_rate_pct is not None else 0
    pct_val = float(annual_rate_pct) if annual_rate_pct is not None else 0.0
    has_cp = 1 if contract_payment_cents is not None else 0
    cp_val = int(contract_payment_cents) if contract_payment_cents is not None else 0
    return consume_result(
        lib,
        lib.twinpencils_infer_rounding_policy_json(
            int(principal_cents),
            int(annual_rate_bps),
            int(term_months),
            obs_b,
            obs_n,
            has_pct,
            pct_val,
            has_cp,
            cp_val,
        ),
    )


# 7. Payment Timing & Forensics (2)

def evaluate_payment_timing(timing_input: JsonLike) -> Any:
    """Evaluate payment cutoff/business-day timing rules."""
    lib = get_lib()
    b, n = encode_json_arg(timing_input, "input")
    return consume_result(lib, lib.twinpencils_evaluate_payment_timing_json(b, n))


def infer_payment_timing(timing_input: JsonLike, observed_interest_cents: int) -> Any:
    """Infer which payment-timing convention matches observed interest."""
    lib = get_lib()
    b, n = encode_json_arg(timing_input, "input")
    return consume_result(
        lib, lib.twinpencils_infer_payment_timing_json(b, n, int(observed_interest_cents))
    )


# 8. Daily Simple Interest (DSI) Replay & 3-View Re-Amortization (2)

def replay_dsi_loan(dsi_input: JsonLike) -> Any:
    """Replay a Daily Simple Interest (DSI) loan."""
    lib = get_lib()
    b, n = encode_json_arg(dsi_input, "input")
    return consume_result(lib, lib.twinpencils_replay_dsi_loan_json(b, n))


def evaluate_dsi_three_view(reamort_input: JsonLike) -> Any:
    """Evaluate original, actual DSI, and re-amortized three-view loan schedules."""
    lib = get_lib()
    b, n = encode_json_arg(reamort_input, "input")
    return consume_result(lib, lib.twinpencils_evaluate_dsi_three_view_json(b, n))


# 9. Servicing, Certification & Analytics (9)

def evaluate_servicing_loan(loan_input: JsonLike) -> Any:
    """Evaluate a servicing loan ledger and produce a ServicingEvaluationReport."""
    lib = get_lib()
    b, n = encode_json_arg(loan_input, "input")
    return consume_result(lib, lib.twinpencils_evaluate_servicing_loan_json(b, n))


def certify_servicing_loan(loan_input: JsonLike) -> Any:
    """Run formal-invariant certification and return ProofCertificateV1 (7 invariants)."""
    lib = get_lib()
    b, n = encode_json_arg(loan_input, "input")
    return consume_result(lib, lib.twinpencils_certify_servicing_loan_json(b, n))


def generate_payoff_schedule(loan_input: JsonLike, from_date: str, through_date: str) -> Any:
    """Generate a day-by-day payoff quote schedule for [from_date, through_date]."""
    lib = get_lib()
    in_b, in_n = encode_json_arg(loan_input, "input")
    f_b, f_n = encode_utf8(from_date, "from_date")
    t_b, t_n = encode_utf8(through_date, "through_date")
    return consume_result(
        lib, lib.twinpencils_generate_payoff_schedule_json(in_b, in_n, f_b, f_n, t_b, t_n)
    )


def evaluate_servicing_portfolio(
    loans: Sequence[Any] | str,
    options: Optional[JsonLike] = None,
) -> Any:
    """Evaluate a batch portfolio of servicing loans."""
    lib = get_lib()
    in_b, in_n = encode_json_arg(loans, "inputs")
    op_b, op_n = encode_optional_json_arg(options, "options")
    return consume_result(
        lib, lib.twinpencils_evaluate_servicing_portfolio_json(in_b, in_n, op_b, op_n)
    )


def compare_interest_methods(compare_input: JsonLike) -> Any:
    """Compare two interest calculation methods on the same loan."""
    lib = get_lib()
    b, n = encode_json_arg(compare_input, "input")
    return consume_result(lib, lib.twinpencils_compare_interest_methods_json(b, n))


def month_end_totals(totals_input: JsonLike) -> Any:
    """Compute month-end accounting roll-forward totals for one loan."""
    lib = get_lib()
    b, n = encode_json_arg(totals_input, "input")
    return consume_result(lib, lib.twinpencils_month_end_totals_json(b, n))


def month_end_portfolio_totals(totals_input: JsonLike) -> Any:
    """Compute month-end accounting roll-forward totals across a portfolio."""
    lib = get_lib()
    b, n = encode_json_arg(totals_input, "input")
    return consume_result(lib, lib.twinpencils_month_end_portfolio_totals_json(b, n))


def split_between_owners(split_input: JsonLike) -> Any:
    """Split loan cash flows across participation owners."""
    lib = get_lib()
    b, n = encode_json_arg(split_input, "input")
    return consume_result(lib, lib.twinpencils_split_between_owners_json(b, n))


def find_modification_terms(mod_input: JsonLike) -> Any:
    """Search modification terms matching a target monthly payment."""
    lib = get_lib()
    b, n = encode_json_arg(mod_input, "input")
    return consume_result(lib, lib.twinpencils_find_modification_terms_json(b, n))


# 9b. Closed-End Extensions (3)

def calculate_dated_apr(apr_input: JsonLike) -> Any:
    """Solve Regulation Z Appendix J dated APR for arbitrary cash-flow dates."""
    lib = get_lib()
    b, n = encode_json_arg(apr_input, "input")
    return consume_result(lib, lib.twinpencils_calculate_dated_apr_json(b, n))


def calculate_period_interest(period_input: JsonLike) -> Any:
    """Calculate period interest with odd-days placement (M-3), ignore-Feb-29 (D-4), and compounding."""
    lib = get_lib()
    b, n = encode_json_arg(period_input, "input")
    return consume_result(lib, lib.twinpencils_calculate_period_interest_json(b, n))


def calculate_precomputed_rebate(rebate_input: JsonLike) -> Any:
    """Calculate precomputed interest rebate (ACTUARIAL or RULE_OF_78 with Rule E-1 warning)."""
    lib = get_lib()
    b, n = encode_json_arg(rebate_input, "input")
    return consume_result(lib, lib.twinpencils_calculate_precomputed_rebate_json(b, n))


# 9c. Mortgage Servicing (5)

def analyze_respa_escrow(escrow_input: JsonLike) -> Any:
    """Run a 12-month RESPA aggregate escrow analysis (12 CFR 1024.17)."""
    lib = get_lib()
    b, n = encode_json_arg(escrow_input, "input")
    return consume_result(lib, lib.twinpencils_analyze_respa_escrow_json(b, n))


def evaluate_pmi_schedule(pmi_input: JsonLike) -> Any:
    """Evaluate HPA PMI cancellation (80%/78%/midpoint) or FHA MIP schedule."""
    lib = get_lib()
    b, n = encode_json_arg(pmi_input, "input")
    return consume_result(lib, lib.twinpencils_evaluate_pmi_schedule_json(b, n))


def evaluate_arm_schedule(arm_input: JsonLike) -> Any:
    """Evaluate an ARM schedule with caps, floor, rounding, and neg-amort recast."""
    lib = get_lib()
    b, n = encode_json_arg(arm_input, "input")
    return consume_result(lib, lib.twinpencils_evaluate_arm_schedule_json(b, n))


def evaluate_buydown_schedule(buydown_input: JsonLike) -> Any:
    """Evaluate a temporary rate buydown (2-1, 3-2-1, 1-0) and subsidy escrow ledger."""
    lib = get_lib()
    b, n = encode_json_arg(buydown_input, "input")
    return consume_result(lib, lib.twinpencils_evaluate_buydown_schedule_json(b, n))


def certify_mortgage_servicing(cert_input: JsonLike) -> Any:
    """Verify conservation and regulatory bounds across mortgage modules."""
    lib = get_lib()
    b, n = encode_json_arg(cert_input, "input")
    return consume_result(lib, lib.twinpencils_certify_mortgage_servicing_json(b, n))


# 9d. Revolving Credit, Credit Cards & HELOCs (3)

def evaluate_revolving_cycle(cycle_input: JsonLike) -> Any:
    """Evaluate a multi-bucket revolving cycle with CARD Act 12 CFR 1026.53 allocation."""
    lib = get_lib()
    b, n = encode_json_arg(cycle_input, "input")
    return consume_result(lib, lib.twinpencils_evaluate_revolving_cycle_json(b, n))


def evaluate_heloc_schedule(heloc_input: JsonLike) -> Any:
    """Evaluate a HELOC draw-to-repayment schedule with credit-limit enforcement."""
    lib = get_lib()
    b, n = encode_json_arg(heloc_input, "input")
    return consume_result(lib, lib.twinpencils_evaluate_heloc_schedule_json(b, n))


def certify_revolving_account(cert_input: JsonLike) -> Any:
    """Verify bucket conservation, CARD Act excess allocation, and HELOC bounds."""
    lib = get_lib()
    b, n = encode_json_arg(cert_input, "input")
    return consume_result(lib, lib.twinpencils_certify_revolving_account_json(b, n))


# 9e. Commercial Credit Facilities, MCA & ASC 842 / IFRS 16 Leasing (3)

def evaluate_credit_facility(facility_input: JsonLike) -> Any:
    """Evaluate a multi-draw credit facility with undrawn fees, interest reserve, and tranche waterfall."""
    lib = get_lib()
    b, n = encode_json_arg(facility_input, "input")
    return consume_result(lib, lib.twinpencils_evaluate_credit_facility_json(b, n))


def evaluate_mca_factor_loan(mca_input: JsonLike) -> Any:
    """Evaluate a factor-rate / MCA schedule and compute its true imputed APR."""
    lib = get_lib()
    b, n = encode_json_arg(mca_input, "input")
    return consume_result(lib, lib.twinpencils_evaluate_mca_factor_loan_json(b, n))


def evaluate_lease_schedule(lease_input: JsonLike) -> Any:
    """Evaluate an ASC 842 / IFRS 16 finance or operating lease schedule."""
    lib = get_lib()
    b, n = encode_json_arg(lease_input, "input")
    return consume_result(lib, lib.twinpencils_evaluate_lease_schedule_json(b, n))


__all__: List[str] = [
    "abi_version",
    "max_monetary_cents",
    "core_version",
    "calculate_fixed_monthly",
    "calculate_loan_schedule",
    "validate_transaction_log",
    "verify_loan",
    "verify_portfolio",
    "explain_loan_differences",
    "explain_portfolio_differences",
    "replay_fee_ledger",
    "compare_fee_ledger",
    "compare_calendars",
    "check_calendar_additivity",
    "calculate_payoff_quote",
    "compare_rounding_modes",
    "simulate_rounding_lifecycle",
    "infer_rounding_policy",
    "evaluate_payment_timing",
    "infer_payment_timing",
    "replay_dsi_loan",
    "evaluate_dsi_three_view",
    "evaluate_servicing_loan",
    "certify_servicing_loan",
    "generate_payoff_schedule",
    "evaluate_servicing_portfolio",
    "compare_interest_methods",
    "month_end_totals",
    "month_end_portfolio_totals",
    "split_between_owners",
    "find_modification_terms",
    "calculate_dated_apr",
    "calculate_period_interest",
    "calculate_precomputed_rebate",
    "analyze_respa_escrow",
    "evaluate_pmi_schedule",
    "evaluate_arm_schedule",
    "evaluate_buydown_schedule",
    "certify_mortgage_servicing",
    "evaluate_revolving_cycle",
    "evaluate_heloc_schedule",
    "certify_revolving_account",
    "evaluate_credit_facility",
    "evaluate_mca_factor_loan",
    "evaluate_lease_schedule",
]
