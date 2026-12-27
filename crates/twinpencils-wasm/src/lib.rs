//! Thin WebAssembly boundary for `twinpencils-core`.
//! All entrypoints take coarse-grained JSON strings and return deterministic JSON strings.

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
use serde_json::Value;
use wasm_bindgen::prelude::*;

fn to_js_err(msg: impl ToString) -> JsValue {
    JsError::new(&msg.to_string()).into()
}

fn f64_to_safe_i64(value: f64, name: &str) -> Result<i64, JsValue> {
    if !value.is_finite() || value.fract() != 0.0 || value.abs() > 9_007_199_254_740_991.0 {
        return Err(to_js_err(format!(
            "{} must be a finite safe integer (|v| <= 9007199254740991)",
            name
        )));
    }
    Ok(value as i64)
}

fn f64_to_safe_u32(value: f64, name: &str) -> Result<u32, JsValue> {
    if !value.is_finite() || value.fract() != 0.0 || value < 0.0 || value > (u32::MAX as f64) {
        return Err(to_js_err(format!(
            "{} must be a finite non-negative 32-bit integer (0..={})",
            name,
            u32::MAX
        )));
    }
    Ok(value as u32)
}

#[wasm_bindgen]
pub fn core_version() -> String {
    format!("twinpencils-core {} (Rust/WASM)", env!("CARGO_PKG_VERSION"))
}

#[wasm_bindgen]
pub fn calculate_fixed_monthly_json(request_json: &str) -> Result<String, JsValue> {
    let val: Value = serde_json::from_str(request_json).map_err(to_js_err)?;
    let out = calculate_fixed_monthly_value(&val);
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn calculate_loan_schedule_json(
    start_date: &str,
    principal_cents: f64,
    annual_rate_bps: f64,
    term_months: f64,
    annual_rate_pct: Option<f64>,
) -> Result<String, JsValue> {
    let start = Ymd::parse(start_date).ok_or_else(|| to_js_err("Invalid startDate"))?;
    let p = f64_to_safe_i64(principal_cents, "principalCents")?;
    let bps = f64_to_safe_i64(annual_rate_bps, "annualRateBps")?;
    let term = f64_to_safe_u32(term_months, "termMonths")?;
    let sched = try_build_fixed_monthly_schedule_with_rate_pct(start, p, bps, annual_rate_pct, term)
        .map_err(to_js_err)?;
    serde_json::to_string(&sched).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn validate_transaction_log_json(log_json: &str, catalog_json: &str) -> Result<String, JsValue> {
    let log: Value = serde_json::from_str(log_json).map_err(to_js_err)?;
    let catalog: Value = serde_json::from_str(catalog_json).map_err(to_js_err)?;
    let out = validate_transaction_log(&log, &catalog);
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn verify_loan_json(case_json: &str, as_of: &str) -> Result<String, JsValue> {
    let val: Value = serde_json::from_str(case_json).map_err(to_js_err)?;
    let out = verify_loan_value(&val, as_of).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn verify_portfolio_json(cases_json: &str, as_of: &str) -> Result<String, JsValue> {
    let vals: Vec<Value> = serde_json::from_str(cases_json).map_err(to_js_err)?;
    let out = verify_portfolio_values(&vals, as_of).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn replay_fee_ledger_json(input_json: &str) -> Result<String, JsValue> {
    let input: FeeLedgerInput = serde_json::from_str(input_json).map_err(to_js_err)?;
    let out = replay_fee_ledger(&input);
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn compare_fee_ledger_json(
    result_json: &str,
    statement_json: Option<String>,
) -> Result<String, JsValue> {
    let result: Value = serde_json::from_str(result_json).map_err(to_js_err)?;
    let statement: Option<ServicerFeeStatement> = match statement_json {
        Some(s) if !s.trim().is_empty() && s.trim() != "null" => {
            Some(serde_json::from_str(&s).map_err(to_js_err)?)
        }
        _ => None,
    };
    let out = compare_fee_ledger(&result, statement.as_ref());
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn compare_calendars_json(
    start_date: &str,
    end_date: &str,
    principal_cents: f64,
    annual_rate_bps: f64,
    rounding_mode_json: &str,
    annual_rate_pct: Option<f64>,
) -> Result<String, JsValue> {
    let mode: RoundingMode = serde_json::from_str(rounding_mode_json).map_err(to_js_err)?;
    let p = f64_to_safe_i64(principal_cents, "principalCents")?;
    let bps = f64_to_safe_i64(annual_rate_bps, "annualRateBps")?;
    let out = compare_calendars_with_rate_pct(start_date, end_date, p, bps, annual_rate_pct, mode)
        .map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn compare_rounding_modes_json(input_decimal: &str, decimals: f64) -> Result<String, JsValue> {
    let dec = f64_to_safe_u32(decimals, "decimals")?;
    let out = compare_all_rounding_modes(input_decimal, dec).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn simulate_rounding_lifecycle_json(input_json: &str) -> Result<String, JsValue> {
    let input: RoundingSimulationInput = serde_json::from_str(input_json).map_err(to_js_err)?;
    let out = simulate_rounding_lifecycle(&input).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn infer_rounding_policy_json(
    principal_cents: f64,
    annual_rate_bps: f64,
    term_months: f64,
    observed_interest_cents_json: &str,
    annual_rate_pct: Option<f64>,
    contract_payment_cents: Option<f64>,
) -> Result<String, JsValue> {
    let obs: Vec<i64> = serde_json::from_str(observed_interest_cents_json).map_err(to_js_err)?;
    let p = f64_to_safe_i64(principal_cents, "principalCents")?;
    let bps = f64_to_safe_i64(annual_rate_bps, "annualRateBps")?;
    let term = f64_to_safe_u32(term_months, "termMonths")?;
    let cp = match contract_payment_cents {
        Some(v) => Some(f64_to_safe_i64(v, "contractPaymentCents")?),
        None => None,
    };
    let out = infer_rounding_policy_with_options(p, bps, annual_rate_pct, term, &obs, cp)
        .map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn evaluate_payment_timing_json(input_json: &str) -> Result<String, JsValue> {
    let input: TimingEvaluationInput = serde_json::from_str(input_json).map_err(to_js_err)?;
    let out = evaluate_payment_timing(&input).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn infer_payment_timing_json(
    input_json: &str,
    observed_interest_cents: f64,
) -> Result<String, JsValue> {
    let input: TimingEvaluationInput = serde_json::from_str(input_json).map_err(to_js_err)?;
    let obs = f64_to_safe_i64(observed_interest_cents, "observedInterestCents")?;
    let out = infer_payment_timing_rule(&input, obs).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn check_calendar_additivity_json(
    start_date: &str,
    mid_date: &str,
    end_date: &str,
) -> Result<String, JsValue> {
    let out = check_calendar_additivity(start_date, mid_date, end_date).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn replay_dsi_loan_json(input_json: &str) -> Result<String, JsValue> {
    let input: DsiInput = serde_json::from_str(input_json).map_err(to_js_err)?;
    let out = replay_dsi_loan(&input).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn evaluate_dsi_three_view_json(input_json: &str) -> Result<String, JsValue> {
    let input: DsiReamortInput = serde_json::from_str(input_json).map_err(to_js_err)?;
    let out = evaluate_dsi_three_view(&input).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn evaluate_servicing_loan_json(input_json: &str) -> Result<String, JsValue> {
    let val: Value = serde_json::from_str(input_json).map_err(to_js_err)?;
    let lid = val
        .get("id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("loan");
    let input: ServicingLoanInput = diagnose_json_value_error(&val, lid).map_err(to_js_err)?;
    let out = evaluate_servicing_loan(&input).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn certify_servicing_loan_json(input_json: &str) -> Result<String, JsValue> {
    let val: Value = serde_json::from_str(input_json).map_err(to_js_err)?;
    let lid = val
        .get("id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("loan");
    let input: ServicingLoanInput = diagnose_json_value_error(&val, lid).map_err(to_js_err)?;
    let out = certify_servicing_loan(&input).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn generate_payoff_schedule_json(
    input_json: &str,
    from_date: &str,
    through_date: &str,
) -> Result<String, JsValue> {
    let val: Value = serde_json::from_str(input_json).map_err(to_js_err)?;
    let lid = val
        .get("id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("loan");
    let input: ServicingLoanInput = diagnose_json_value_error(&val, lid).map_err(to_js_err)?;
    let out = generate_payoff_schedule(&input, from_date, through_date).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn evaluate_servicing_portfolio_json(
    inputs_json: &str,
    options_json: Option<String>,
) -> Result<String, JsValue> {
    let vals: Vec<Value> = serde_json::from_str(inputs_json).map_err(to_js_err)?;
    let opts: Option<ServicingPortfolioOptions> = match options_json {
        Some(s) if !s.trim().is_empty() && s.trim() != "null" => {
            Some(serde_json::from_str(&s).map_err(to_js_err)?)
        }
        _ => None,
    };
    let out = evaluate_servicing_portfolio_values(&vals, opts.as_ref());
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn explain_loan_differences_json(case_json: &str, as_of: &str) -> Result<String, JsValue> {
    let val: Value = serde_json::from_str(case_json).map_err(to_js_err)?;
    let out = explain_loan_differences_value(&val, as_of).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn explain_portfolio_differences_json(
    cases_json: &str,
    as_of: &str,
) -> Result<String, JsValue> {
    let vals: Vec<Value> = serde_json::from_str(cases_json).map_err(to_js_err)?;
    let out = explain_portfolio_differences_values(&vals, as_of).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn calculate_payoff_quote_json(
    principal_cents: f64,
    annual_rate_bps: f64,
    last_payment_date: &str,
    payoff_date: &str,
    convention_json: &str,
    rounding_mode_json: &str,
    unpaid_fees_cents: f64,
    annual_rate_pct: Option<f64>,
) -> Result<String, JsValue> {
    let conv: DayCountConvention = serde_json::from_str(convention_json).map_err(to_js_err)?;
    let mode: RoundingMode = serde_json::from_str(rounding_mode_json).map_err(to_js_err)?;
    let p = f64_to_safe_i64(principal_cents, "principalCents")?;
    let bps = f64_to_safe_i64(annual_rate_bps, "annualRateBps")?;
    let fees = f64_to_safe_i64(unpaid_fees_cents, "unpaidFeesCents")?;
    let out = calculate_payoff_quote_with_rate_pct(
        p,
        bps,
        annual_rate_pct,
        last_payment_date,
        payoff_date,
        conv,
        mode,
        fees,
    )
    .map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn compare_interest_methods_json(input_json: &str) -> Result<String, JsValue> {
    let out = compare_interest_methods_from_json(input_json).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn month_end_totals_json(input_json: &str) -> Result<String, JsValue> {
    let val: Value = serde_json::from_str(input_json).map_err(to_js_err)?;
    let input: MonthEndTotalsInput =
        diagnose_json_value_error(&val, "monthEndTotals").map_err(to_js_err)?;
    let out = month_end_totals(&input).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn month_end_portfolio_totals_json(input_json: &str) -> Result<String, JsValue> {
    let input: MonthEndPortfolioTotalsInput = serde_json::from_str(input_json).map_err(to_js_err)?;
    let out = month_end_portfolio_totals(&input).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn split_between_owners_json(input_json: &str) -> Result<String, JsValue> {
    let input: SplitBetweenOwnersInput = serde_json::from_str(input_json).map_err(to_js_err)?;
    let out = split_between_owners(&input).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn find_modification_terms_json(input_json: &str) -> Result<String, JsValue> {
    let val: Value = serde_json::from_str(input_json).map_err(to_js_err)?;
    let input: FindModificationTermsInput =
        diagnose_json_value_error(&val, "findModificationTerms").map_err(to_js_err)?;
    let out = find_modification_terms(&input).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn calculate_dated_apr_json(input_json: &str) -> Result<String, JsValue> {
    let input: DatedAprInput = serde_json::from_str(input_json).map_err(to_js_err)?;
    let out = calculate_dated_apr(&input).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn calculate_period_interest_json(input_json: &str) -> Result<String, JsValue> {
    let input: PeriodInterestInput = serde_json::from_str(input_json).map_err(to_js_err)?;
    let out = calculate_period_interest(&input).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn calculate_precomputed_rebate_json(input_json: &str) -> Result<String, JsValue> {
    let input: PrecomputedRebateInput = serde_json::from_str(input_json).map_err(to_js_err)?;
    let out = calculate_precomputed_rebate(&input).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn analyze_respa_escrow_json(input_json: &str) -> Result<String, JsValue> {
    let input: RespaEscrowInput = serde_json::from_str(input_json).map_err(to_js_err)?;
    let out = analyze_respa_escrow(&input).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn evaluate_pmi_schedule_json(input_json: &str) -> Result<String, JsValue> {
    let input: PmiScheduleInput = serde_json::from_str(input_json).map_err(to_js_err)?;
    let out = evaluate_pmi_schedule(&input).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn evaluate_arm_schedule_json(input_json: &str) -> Result<String, JsValue> {
    let input: ArmScheduleInput = serde_json::from_str(input_json).map_err(to_js_err)?;
    let out = evaluate_arm_schedule(&input).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn evaluate_buydown_schedule_json(input_json: &str) -> Result<String, JsValue> {
    let input: BuydownScheduleInput = serde_json::from_str(input_json).map_err(to_js_err)?;
    let out = evaluate_buydown_schedule(&input).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn certify_mortgage_servicing_json(input_json: &str) -> Result<String, JsValue> {
    let input: MortgageCertificationInput = serde_json::from_str(input_json).map_err(to_js_err)?;
    let out = certify_mortgage_servicing(&input).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn evaluate_revolving_cycle_json(input_json: &str) -> Result<String, JsValue> {
    let input: RevolvingCycleInput = serde_json::from_str(input_json).map_err(to_js_err)?;
    let out = evaluate_revolving_cycle(&input).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn evaluate_heloc_schedule_json(input_json: &str) -> Result<String, JsValue> {
    let input: HelocScheduleInput = serde_json::from_str(input_json).map_err(to_js_err)?;
    let out = evaluate_heloc_schedule(&input).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn certify_revolving_account_json(input_json: &str) -> Result<String, JsValue> {
    let input: RevolvingCertificationInput = serde_json::from_str(input_json).map_err(to_js_err)?;
    let out = certify_revolving_account(&input).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn evaluate_credit_facility_json(input_json: &str) -> Result<String, JsValue> {
    let input: CreditFacilityInput = serde_json::from_str(input_json).map_err(to_js_err)?;
    let out = evaluate_credit_facility(&input).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn evaluate_mca_factor_loan_json(input_json: &str) -> Result<String, JsValue> {
    let input: McaFactorLoanInput = serde_json::from_str(input_json).map_err(to_js_err)?;
    let out = evaluate_mca_factor_loan(&input).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[wasm_bindgen]
pub fn evaluate_lease_schedule_json(input_json: &str) -> Result<String, JsValue> {
    let input: LeaseScheduleInput = serde_json::from_str(input_json).map_err(to_js_err)?;
    let out = evaluate_lease_schedule(&input).map_err(to_js_err)?;
    serde_json::to_string(&out).map_err(to_js_err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wasm_core_version_matches_cargo_pkg_version() {
        let v = core_version();
        assert!(v.contains(env!("CARGO_PKG_VERSION")), "unexpected core_version: {}", v);
    }

    #[test]
    fn wasm_safe_numeric_conversions_and_json_bridges_work() {
        assert_eq!(f64_to_safe_i64(1_200_000.0, "p").unwrap(), 1_200_000);
        assert_eq!(f64_to_safe_u32(360.0, "t").unwrap(), 360);

        let sched_json = calculate_loan_schedule_json("2025-01-01", 1_200_000.0, 1200.0, 12.0, None).unwrap();
        let sched: Value = serde_json::from_str(&sched_json).unwrap();
        assert_eq!(sched["regularPaymentCents"], 106_619);

        let payoff_json = calculate_payoff_quote_json(
            3_660_000.0,
            1000.0,
            "2024-01-01",
            "2024-02-01",
            "\"ACTUAL_ACTUAL\"",
            "\"ROUND_HALF_EVEN\"",
            2500.0,
            None,
        )
        .unwrap();
        let payoff: Value = serde_json::from_str(&payoff_json).unwrap();
        assert_eq!(payoff["totalPayoffCents"], 3_693_500);
    }
}
