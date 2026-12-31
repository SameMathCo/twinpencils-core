//! Portfolio verification & difference forensics engine
//! (`reconstruct_loan`, `verify_loan`, `verify_portfolio`, `dashboard_totals`,
//! `explain_loan_differences`, `explain_portfolio_differences`).
//!
//! Supports both scheduled-interest (`AMORTIZED`) and daily-interest (`DAILY_SIMPLE_INTEREST`)
//! loans (#25), 0-payment loans, per-loan error isolation, tolerance in cents, and
//! exact-to-the-cent forensic cause explanation (#38).

use crate::calendar::{resolve_rate_millionths, try_interest_cents_exact, DayCountConvention};
use crate::date::Ymd;
use crate::dsi::{
    accrue_across_rates_and_anchors, accrue_across_rates_and_anchors_with_carry,
    accrue_across_rates_exact, accrue_within_billing_period, encode_us30_anchor_schedule,
    resolve_dsi_due_dates, DsiExactCarry, DsiInterestRoundingRule, DsiRateSegment,
    WithinBillingPeriodAccrual,
};
use crate::rounding::{round_rational, RoundingMode};
use crate::servicing::{
    diagnose_json_value_error, evaluate_servicing_loan, solve_level_payment_on_dates, BillingModel,
    ServicingDatedFee, ServicingDueDateOverride, ServicingLoanInput,
};
use crate::{checked_add_i64, checked_sub_i64};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LoanPayment {
    pub id: String,
    pub date: String,
    pub amount: f64,
    /// When true, applies the payment directly to principal across all 3 billing models (#63).
    #[serde(default)]
    pub principal_only: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Loan {
    pub id: String,
    pub loan_amount: f64,
    /// Annual interest rate as a decimal fraction (e.g. `0.12` for 12%). Optional when `annualRatePct` is provided (#57).
    #[serde(default = "crate::calendar::fraction_not_given", skip_serializing_if = "crate::calendar::is_fraction_not_given")]
    pub annual_interest_rate: f64,
    /// Optional annual interest rate as a percentage (e.g. `12` for 12%, matching `ServicingLoanInput`, #57).
    #[serde(default)]
    pub annual_rate_pct: Option<f64>,
    pub term: u32,
    pub start_date: String,
    pub payments: Vec<LoanPayment>,
    /// Optional billing model (`AMORTIZED` default, or `DAILY_SIMPLE_INTEREST` for daily-interest books, #25).
    #[serde(default)]
    pub billing_model: Option<BillingModel>,
    /// Optional day-count convention (defaults to `THIRTY_360` for Amortized, `ACTUAL_365` for DSI, #25).
    #[serde(default)]
    pub convention: Option<DayCountConvention>,
    /// Optional rounding mode (defaults to `ROUND_HALF_EVEN`, #25).
    #[serde(default)]
    pub rounding_mode: Option<RoundingMode>,
    /// Optional contract regular payment in cents (#24/#25).
    #[serde(default)]
    pub contract_payment_cents: Option<i64>,
    /// Optional tolerance in cents; deltas with `|reported - expected| <= toleranceCents` are not flagged (#25).
    #[serde(default)]
    pub tolerance_cents: Option<i64>,
    /// Optional scheduled due day (1..=31) for `ACTUAL_ACTUAL_ICMA` or billing-period rounding.
    #[serde(default)]
    pub due_day: Option<u8>,
    /// Optional first scheduled due date (`YYYY-MM-DD`, #62) for `WITHIN_BILLING_PERIOD` and real-due-date schedules.
    #[serde(default)]
    pub first_due_date: Option<String>,
    /// Optional explicit ordered list of billing due dates (`YYYY-MM-DD`, #62).
    #[serde(default)]
    pub due_dates: Vec<String>,
    /// Optional per-period due-date overrides (`{ period, dueDate, reason? }`, #62), matching `ServicingLoanInput.dueDateOverrides`.
    #[serde(default)]
    pub due_date_overrides: Vec<ServicingDueDateOverride>,
    /// Optional DSI interest rounding rule (`PER_PAYMENT` or `WITHIN_BILLING_PERIOD`, #26).
    #[serde(default)]
    pub interest_rounding_rule: Option<DsiInterestRoundingRule>,
    /// Optional dated rate changes for daily-interest reconstruction & forensics (#38).
    #[serde(default)]
    pub rate_changes: Vec<DsiRateSegment>,
    /// Optional dated fees for fee-aware reconstruction & `FEE_SKIPPED` forensics (#33/#38).
    #[serde(default)]
    pub fees: Vec<ServicingDatedFee>,
    /// Optional early-payment window in days for `MONTHLY_ON_BALANCE` (#44; defaults to 15 when omitted).
    #[serde(default)]
    pub early_payment_window_days: Option<u32>,
    /// `MONTHLY_ON_BALANCE` only: `'RECEIVED'` (default) or `'DUE_DATE'` (#178).
    #[serde(default)]
    pub regular_payments_count_from: Option<crate::servicing::RegularPaymentCountRule>,
}

impl Default for Loan {
    fn default() -> Self {
        Self {
            id: String::new(),
            loan_amount: 0.0,
            annual_interest_rate: 0.0,
            annual_rate_pct: None,
            term: 12,
            start_date: "2026-01-01".into(),
            payments: Vec::new(),
            billing_model: None,
            convention: None,
            rounding_mode: None,
            contract_payment_cents: None,
            tolerance_cents: None,
            due_day: None,
            first_due_date: None,
            due_dates: Vec::new(),
            due_date_overrides: Vec::new(),
            interest_rounding_rule: None,
            rate_changes: Vec::new(),
            fees: Vec::new(),
            early_payment_window_days: None,
            regular_payments_count_from: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Posting {
    pub interest: f64,
    pub fees: f64,
    pub principal: f64,
    pub balance: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SeedEvidence {
    pub payment_id: String,
    pub field: String,
    pub amount: f64,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LoanCase {
    pub loan: Loan,
    pub reported: HashMap<String, Posting>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<SeedEvidence>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReconstructedPayment {
    pub id: String,
    pub date: String,
    pub amount: f64,
    pub expected: Posting,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FieldComparison {
    pub field: String,
    pub expected: f64,
    pub reported: f64,
    pub delta: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VerifiedRow {
    pub id: String,
    pub date: String,
    pub amount: f64,
    pub comparisons: Vec<FieldComparison>,
    pub changes: Vec<FieldComparison>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifiedLoan {
    pub core_version: String,
    pub loan: Loan,
    pub rows: Vec<VerifiedRow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_difference: Option<VerifiedRow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<SeedEvidence>,
    pub ending_balance: FieldComparison,
    pub ending_balance_delta: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GapHistoryPoint {
    pub month: String,
    pub gap: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardTotals {
    pub expected: f64,
    pub reported: f64,
    pub receipts: usize,
    pub received: f64,
    pub principal: f64,
    pub interest: f64,
    pub fees: f64,
    pub history: Vec<GapHistoryPoint>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PortfolioLoanError {
    pub loan_id: String,
    pub error: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortfolioReport {
    pub core_version: String,
    pub as_of: String,
    pub checked: usize,
    pub matched: usize,
    pub largest_difference: f64,
    pub results: Vec<VerifiedLoan>,
    pub errors: Vec<PortfolioLoanError>,
    pub flagged: usize,
    pub affected: f64,
    pub totals: DashboardTotals,
}

// ==================== ISSUE #38: DIFFERENCE FORENSICS ====================

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DifferenceCause {
    pub code: String,
    pub detail: String,
    pub later_payments_explained: usize,
    pub later_payments: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplainedDifference {
    pub payment_id: String,
    pub date: String,
    pub field: String,
    pub expected_cents: i64,
    pub reported_cents: i64,
    pub delta_cents: i64,
    /// `"EXPECTED_CONTRACT"` when contract rules support the expected figure, or `"INPUT_INCOMPLETE"`
    /// when the difference stems from information missing from the loan input (e.g. an undated fee).
    pub supported_side: String,
    pub causes: Vec<DifferenceCause>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoanDifferenceExplanation {
    pub core_version: String,
    pub loan_id: String,
    pub as_of: String,
    pub differences: Vec<ExplainedDifference>,
    pub ending_balance_delta_cents: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primary_cause: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PortfolioCauseGroup {
    pub code: String,
    pub loan_count: usize,
    pub loan_ids: Vec<String>,
    pub total_impact_cents: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortfolioExplanationReport {
    pub core_version: String,
    pub as_of: String,
    pub checked: usize,
    pub loans_with_differences: usize,
    pub loans: Vec<LoanDifferenceExplanation>,
    pub cause_groups: Vec<PortfolioCauseGroup>,
    pub errors: Vec<PortfolioLoanError>,
}

fn usd_to_cents_with_limit(value: f64, name: &str, max_abs_cents: f64) -> Result<i64, String> {
    if !value.is_finite() {
        return Err(format!("{} needs a whole-cent USD amount", name));
    }
    let scaled = value * 100.0;
    let rounded = scaled.round();
    if (scaled - rounded).abs() > 1e-6 || rounded.abs() > max_abs_cents {
        return Err(format!(
            "{} needs a whole-cent USD amount within ±${:.0}",
            name,
            max_abs_cents / 100.0
        ));
    }
    Ok(rounded as i64)
}

fn usd_to_cents(value: f64, name: &str) -> Result<i64, String> {
    usd_to_cents_with_limit(value, name, crate::MAX_MONETARY_CENTS as f64)
}

/// Parses computed USD deltas or portfolio aggregates that may exceed ±$1T while remaining exact
/// IEEE-754 safe-integer cents (|cents| <= 2^53 - 1).
fn usd_to_cents_safe(value: f64, name: &str) -> Result<i64, String> {
    usd_to_cents_with_limit(value, name, 9_007_199_254_740_991.0)
}

fn cents_to_usd(cents: i64) -> f64 {
    (cents as f64) / 100.0
}

fn loan_rate_millionths(loan: &Loan) -> Result<i64, String> {
    if let Some(pct) = loan.annual_rate_pct {
        if !pct.is_finite() || !(0.0..=1000.0).contains(&pct) {
            return Err(format!(
                "{} needs a finite non-negative annualRatePct (0..=1000)",
                loan.id
            ));
        }
        return Ok((pct * 10_000.0).round() as i64);
    }
    if loan.annual_interest_rate.is_nan() {
        return Err(format!(
            "{}: the interest rate is missing: give annualInterestRate (0.12 for 12%) or annualRatePct, 0 for no interest",
            loan.id
        ));
    }
    if !loan.annual_interest_rate.is_finite() || loan.annual_interest_rate < 0.0 {
        return Err(format!(
            "{} needs a finite non-negative annual interest rate",
            loan.id
        ));
    }
    if loan.annual_interest_rate > 10.0 {
        return Err(format!(
            "{}: annualInterestRate is a fraction: use 0.12 for 12% (or pass annualRatePct)",
            loan.id
        ));
    }
    Ok((loan.annual_interest_rate * 1_000_000.0).round() as i64)
}

fn parse_rate_changes(segments: &[DsiRateSegment]) -> Result<Vec<(Ymd, i64)>, String> {
    let mut out: Vec<(Ymd, usize, i64)> = Vec::with_capacity(segments.len());
    for (idx, seg) in segments.iter().enumerate() {
        let d = Ymd::parse(&seg.effective_date)
            .ok_or_else(|| format!("Invalid rateChange effectiveDate: {}", seg.effective_date))?;
        let rm = resolve_rate_millionths(seg.annual_rate_bps, seg.annual_rate_pct)?;
        out.push((d, idx, rm));
    }
    out.sort_by_key(|&(d, idx, _)| (d, idx));
    let mut dedup: Vec<(Ymd, i64)> = Vec::with_capacity(out.len());
    for (d, _, rm) in out {
        if let Some(last) = dedup.last_mut() {
            if last.0 == d {
                last.1 = rm;
                continue;
            }
        }
        dedup.push((d, rm));
    }
    Ok(dedup)
}

#[derive(Clone)]
struct VerifyFeeState {
    effective_date: Ymd,
    waived_date: Option<Ymd>,
    amount_cents: i64,
    paid_cents: i64,
}

fn parse_verify_fees(fees: &[ServicingDatedFee]) -> Result<Vec<VerifyFeeState>, String> {
    let mut out = Vec::with_capacity(fees.len());
    for f in fees {
        let eff = Ymd::parse(&f.effective_date)
            .ok_or_else(|| format!("Invalid fee effectiveDate for {}: {}", f.id, f.effective_date))?;
        if !(0..=crate::MAX_MONETARY_CENTS).contains(&f.amount_cents) {
            return Err(format!("Fee {} amountCents out of range", f.id));
        }
        let waived = match &f.waived_date {
            Some(s) if !s.trim().is_empty() => Some(
                Ymd::parse(s)
                    .ok_or_else(|| format!("Invalid fee waivedDate for {}: {}", f.id, s))?,
            ),
            _ => None,
        };
        out.push(VerifyFeeState {
            effective_date: eff,
            waived_date: waived,
            amount_cents: f.amount_cents,
            paid_cents: 0,
        });
    }
    out.sort_by_key(|f| f.effective_date);
    Ok(out)
}

/// Reconstructs payment allocations for either a scheduled-interest (`AMORTIZED`, default 30E/360)
/// or daily-interest (`DAILY_SIMPLE_INTEREST`, default ACTUAL/365) USD loan (#25).
pub fn reconstruct_loan(loan: &Loan, as_of: &str) -> Result<Vec<ReconstructedPayment>, String> {
    let current_date = Ymd::parse(as_of).ok_or_else(|| format!("Invalid asOf date: {}", as_of))?;
    let start_date =
        Ymd::parse(&loan.start_date).ok_or_else(|| format!("Invalid startDate: {}", loan.start_date))?;
    let principal_cents = usd_to_cents(loan.loan_amount, &loan.id)?;
    if principal_cents <= 0 {
        return Err(format!("{} needs a positive loan amount", loan.id));
    }
    let base_rate_m = loan_rate_millionths(loan)?;
    if loan.term == 0 || loan.term > 360 {
        return Err(format!("{} needs a positive term (1..360)", loan.id));
    }
    if let Some(cp) = loan.contract_payment_cents {
        if !(0..=crate::MAX_MONETARY_CENTS).contains(&cp) {
            return Err(format!("{} contractPaymentCents out of range", loan.id));
        }
    }
    if let Some(tol) = loan.tolerance_cents {
        if !(0..=crate::MAX_MONETARY_CENTS).contains(&tol) {
            return Err(format!("{} toleranceCents out of range", loan.id));
        }
    }

    // Sort deposits chronologically by effectiveDate (stable order preserves ties)
    let mut deposits: Vec<(Ymd, &LoanPayment, i64)> = Vec::with_capacity(loan.payments.len());
    for p in &loan.payments {
        let amt = usd_to_cents(p.amount, &format!("{}/{}", loan.id, p.id))?;
        if amt <= 0 {
            return Err(format!("{}/{} needs a positive payment", loan.id, p.id));
        }
        let eff = Ymd::parse(&p.date).ok_or_else(|| format!("{}/{} has invalid date", loan.id, p.id))?;
        if eff > current_date {
            return Err(format!("{}/{} is after {}", loan.id, p.id, as_of));
        }
        deposits.push((eff, p, amt));
    }
    deposits.sort_by_key(|(d, _, _)| *d);

    let billing_model = loan.billing_model.unwrap_or(BillingModel::Amortized);
    let rounding_mode = loan.rounding_mode.unwrap_or(RoundingMode::RoundHalfEven);
    if loan.regular_payments_count_from == Some(crate::servicing::RegularPaymentCountRule::DueDate)
        && billing_model != BillingModel::MonthlyOnBalance
    {
        return Err(
            "regularPaymentsCountFrom: 'DUE_DATE' is only supported for MONTHLY_ON_BALANCE".into(),
        );
    }
    let mut fee_states = parse_verify_fees(&loan.fees)?;

    if billing_model == BillingModel::DailySimpleInterest {
        let convention = loan.convention.unwrap_or(DayCountConvention::Actual365);
        let rate_changes = parse_rate_changes(&loan.rate_changes)?;
        let anchor_day_opt = if convention == DayCountConvention::ActualActualIcma {
            Some(loan.due_day.unwrap_or(start_date.day))
        } else {
            loan.due_day
        };
        let due_day = loan.due_day.unwrap_or(start_date.day);
        let rounding_rule = loan
            .interest_rounding_rule
            .unwrap_or(DsiInterestRoundingRule::PerPayment);
        let (resolved_due_dates, raw_anchor_schedule) = resolve_dsi_due_dates(
            start_date,
            current_date,
            loan.due_day,
            loan.first_due_date.as_deref(),
            &loan.due_dates,
            &loan.due_date_overrides,
        )?;
        let (us30_default_anchor, anchor_schedule) = if convention == DayCountConvention::Thirty360Us {
            encode_us30_anchor_schedule(start_date, loan.due_day, &resolved_due_dates, &raw_anchor_schedule)
        } else {
            (None, raw_anchor_schedule)
        };
        let anchor_day_opt = if convention == DayCountConvention::Thirty360Us {
            us30_default_anchor
        } else {
            anchor_day_opt
        };
        let due_day = if convention == DayCountConvention::Thirty360Us {
            us30_default_anchor.unwrap_or(due_day)
        } else {
            due_day
        };

        let mut bal = principal_cents;
        let mut unpaid_int = 0i64;
        let mut cursor = start_date;
        let mut wbp_state = WithinBillingPeriodAccrual::new();
        let mut keep_carry: Option<DsiExactCarry> = None;
        let mut out = Vec::with_capacity(deposits.len());

        for (eff, p, amt_cents) in deposits {
            if eff > cursor && bal > 0 {
                let (acc, _) = if rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod {
                    accrue_within_billing_period(
                        bal,
                        cursor,
                        eff,
                        base_rate_m,
                        &rate_changes,
                        convention,
                        rounding_mode,
                        due_day,
                        &anchor_schedule,
                        12,
                        &resolved_due_dates,
                        &mut wbp_state,
                        None,
                        None,
                    )?
                } else if rounding_rule == DsiInterestRoundingRule::KeepFraction {
                    let (a, em, nc) = accrue_across_rates_and_anchors_with_carry(
                        bal,
                        cursor,
                        eff,
                        base_rate_m,
                        &rate_changes,
                        convention,
                        rounding_mode,
                        anchor_day_opt,
                        &anchor_schedule,
                        12,
                        keep_carry.take(),
                        None,
                        None,
                    )?;
                    keep_carry = nc.map(DsiExactCarry::keep_fraction_only);
                    (a, em)
                } else {
                    accrue_across_rates_and_anchors(
                        bal,
                        cursor,
                        eff,
                        base_rate_m,
                        &rate_changes,
                        convention,
                        rounding_mode,
                        anchor_day_opt,
                        &anchor_schedule,
                        12,
                        None,
                        None,
                    )?
                };
                unpaid_int = checked_add_i64(unpaid_int, acc, "verifyDsiInterest")?;
                cursor = eff;
            } else if eff > cursor {
                cursor = eff;
            }

            let (alloc_fees, alloc_int, alloc_prin) = if p.principal_only {
                let ap = amt_cents.min(bal);
                bal -= ap;
                (0i64, 0i64, ap)
            } else {
                let mut rem = amt_cents;
                let mut af = 0i64;
                for f in &mut fee_states {
                    if rem <= 0 {
                        break;
                    }
                    if f.effective_date <= eff && f.waived_date.is_none_or(|w| eff < w) {
                        let due = (f.amount_cents - f.paid_cents).max(0);
                        let pf = rem.min(due);
                        f.paid_cents += pf;
                        af += pf;
                        rem -= pf;
                    }
                }
                let ai = rem.min(unpaid_int);
                unpaid_int -= ai;
                rem -= ai;

                let ap = rem.min(bal);
                bal -= ap;
                // Issue #63: do NOT throw on closing payoff overpayment; report via field comparisons + toleranceCents!
                (af, ai, ap)
            };
            if rounding_rule == DsiInterestRoundingRule::KeepFraction && unpaid_int <= 0 {
                keep_carry = None;
            }
            out.push(ReconstructedPayment {
                id: p.id.clone(),
                date: eff.to_iso(),
                amount: cents_to_usd(amt_cents),
                expected: Posting {
                    interest: cents_to_usd(alloc_int),
                    fees: cents_to_usd(alloc_fees),
                    principal: cents_to_usd(alloc_prin),
                    balance: cents_to_usd(bal),
                },
            });
        }
        return Ok(out);
    }

    if billing_model == BillingModel::MonthlyOnBalance {
        let early_window_days = loan.early_payment_window_days.unwrap_or(15);
        if early_window_days > 365 {
            return Err(format!("{} earlyPaymentWindowDays must be 0..=365", loan.id));
        }
        let rate_changes = parse_rate_changes(&loan.rate_changes)?;
        let anchor_day = loan.due_day.unwrap_or(start_date.day);
        let due_dates: Vec<Ymd> = (1..=loan.term)
            .map(|k| start_date.add_months(k as i32, Some(anchor_day)))
            .collect();
        let convention = loan.convention.unwrap_or(DayCountConvention::Thirty360);

        // Compute scheduled bill amounts so early-window checks match `evaluateServicingLoan` (#55)
        let sched_pmt = if let Some(cp) = loan.contract_payment_cents {
            cp
        } else if base_rate_m == 0 {
            (principal_cents + loan.term as i64 - 1) / (loan.term as i64)
        } else {
            let r = (base_rate_m as f64) / 12_000_000.0;
            let n = loan.term as f64;
            let factor = (1.0 + r).powf(n);
            if factor.is_finite() && factor > 1.0 {
                ((principal_cents as f64) * (r * factor) / (factor - 1.0)).round() as i64
            } else {
                ((principal_cents as f64) * r).round() as i64
            }
        };
        let mut bill_rem: Vec<i64> = Vec::with_capacity(due_dates.len());
        {
            let mut sb = principal_cents;
            for idx in 0..due_dates.len() {
                let period_int = if sb > 0 {
                    let num = (sb as i128).saturating_mul(base_rate_m as i128);
                    crate::i128_to_i64_checked(
                        round_rational(num, 12_000_000i128, rounding_mode),
                        "verifyMobSchedInt",
                    )?
                } else {
                    0
                };
                let td = if idx + 1 == due_dates.len() {
                    checked_add_i64(sb, period_int, "verifyMobSchedFinal")?
                } else {
                    let prin_part = (sched_pmt - period_int).max(0).min(sb);
                    sb -= prin_part;
                    checked_add_i64(period_int, prin_part, "verifyMobSchedBill")?
                };
                bill_rem.push(td);
            }
        }

        let mut bal = principal_cents;
        let mut unpaid_int = 0i64;
        let mut next_bi = 0usize;
        let mut last_assessed = start_date;
        let mut paid_early = false;
        let mut out = Vec::with_capacity(deposits.len());
        let mob_due_date_mode =
            loan.regular_payments_count_from == Some(crate::servicing::RegularPaymentCountRule::DueDate);
        let mut open_billed_prin = 0i64;
        let mob_basis = |b: i64, ob: i64, nbi: usize| -> i64 {
            if !mob_due_date_mode || nbi >= due_dates.len() {
                b
            } else {
                (b - ob).max(0)
            }
        };

        let assess_one = |bi: usize, due_d: Ymd, p: i64, bill_rem_bi: i64, ui: &mut i64, last_a: &mut Ymd, ob: &mut i64| -> Result<(), String> {
            let period_start = *last_a;
            let basis = if mob_due_date_mode { (p - *ob).max(0) } else { p };
            let mut assessed = 0i64;
            if basis > 0 {
                // Issue #56: use rate active at period start (never reach back over prior month)
                let rate_m = rate_changes
                    .iter()
                    .rev()
                    .find(|(d, _)| *d <= period_start)
                    .map(|(_, r)| *r)
                    .unwrap_or(base_rate_m);
                let num = (basis as i128)
                    .checked_mul(rate_m as i128)
                    .ok_or_else(|| "verify MONTHLY_ON_BALANCE interest overflow".to_string())?;
                let monthly_int = crate::i128_to_i64_checked(
                    round_rational(num, 12_000_000i128, rounding_mode),
                    "verifyMobMonthlyInt",
                )?;
                assessed = monthly_int;
                *ui = checked_add_i64(*ui, monthly_int, "verifyMobUnpaidInt")?;
            }
            if mob_due_date_mode && bi + 1 < due_dates.len() {
                let open_bill_pi = bill_rem_bi.max(0);
                let bill_prin_part = (open_bill_pi - assessed).max(0).min(basis);
                *ob = checked_add_i64(*ob, bill_prin_part, "verifyMobOpenBilledPrin")?.min(p);
            }
            *last_a = due_d;
            Ok(())
        };

        for (eff, p, amt_cents) in deposits {
            while !paid_early && next_bi < due_dates.len() && due_dates[next_bi] <= eff {
                let bi = next_bi;
                let due_d = due_dates[bi];
                next_bi += 1;
                assess_one(bi, due_d, bal, bill_rem[bi], &mut unpaid_int, &mut last_assessed, &mut open_billed_prin)?;
            }

            // Issue #63: principal-only payment skips payoff/early-window & fee/interest allocation
            if p.principal_only {
                let alloc_prin = amt_cents.min(bal);
                bal -= alloc_prin;
                open_billed_prin = open_billed_prin.min(bal);
                if bal == 0 && unpaid_int <= 0 {
                    paid_early = true;
                }
                out.push(ReconstructedPayment {
                    id: p.id.clone(),
                    date: eff.to_iso(),
                    amount: cents_to_usd(amt_cents),
                    expected: Posting {
                        interest: 0.0,
                        fees: 0.0,
                        principal: cents_to_usd(alloc_prin),
                        balance: cents_to_usd(bal),
                    },
                });
                continue;
            }

            let mut fees_due_now = 0i64;
            for f in &fee_states {
                if f.effective_date <= eff && f.waived_date.is_none_or(|w| eff < w) {
                    fees_due_now += (f.amount_cents - f.paid_cents).max(0);
                }
            }

            // The part of this payment that settles what is overdue, when the rest pays the next bill (#149).
            let mut overdue_part = 0i64;
            let mut first_early_assessed_bi: Option<usize> = None;
            let mut settled_or_near_mob = false;
            let early_win_check = |idx: usize| -> bool {
                idx < due_dates.len()
                    && early_window_days > 0
                    && {
                        let de = eff.days_between(due_dates[idx]);
                        de > 0 && de <= early_window_days as i64
                    }
            };
            // Issue #49 & #55: Compare against payoff quote BEFORE early-window/regular logic!
            if !paid_early && bal > 0 {
                let stub_basis = mob_basis(bal, open_billed_prin, next_bi);
                let stub = if eff > last_assessed && stub_basis > 0 {
                    let sr = rate_changes
                        .iter()
                        .rev()
                        .find(|(d, _)| *d <= last_assessed)
                        .map(|(_, r)| *r)
                        .unwrap_or(base_rate_m);
                    let wps = None;
                    crate::servicing::mob_accrue_across_rates_and_anchors(
                        stub_basis,
                        last_assessed,
                        eff,
                        sr,
                        &[],
                        convention,
                        rounding_mode,
                        Some(anchor_day),
                        &[],
                        12,
                        wps,
                        None,
                        None,
                    )?
                    .0
                } else {
                    0
                };
                let full_need = fees_due_now + unpaid_int.max(0) + stub + bal;
                let mut settled_or_near = false;
                if amt_cents >= full_need {
                    unpaid_int = checked_add_i64(unpaid_int, stub, "verifyMobPayoffStub")?;
                    last_assessed = eff;
                    paid_early = true;
                    settled_or_near = true;
                } else if amt_cents >= bal {
                    unpaid_int = checked_add_i64(unpaid_int, stub, "verifyMobNearPayoffStub")?;
                    last_assessed = eff;
                    settled_or_near = true;
                }
                settled_or_near_mob = settled_or_near;
                if !settled_or_near {
                    let in_early_win = early_win_check(next_bi);
                    let overdue_bills: i64 = bill_rem
                        .iter()
                        .zip(due_dates.iter())
                        .filter(|&(_, &dy)| dy <= eff)
                        .map(|(&r, _)| r.max(0))
                        .sum();
                    if in_early_win && unpaid_int <= 0 && overdue_bills == 0 {
                        let bi = next_bi;
                        let due_d = due_dates[bi];
                        next_bi += 1;
                        assess_one(bi, due_d, bal, bill_rem[bi], &mut unpaid_int, &mut last_assessed, &mut open_billed_prin)?;
                        first_early_assessed_bi = Some(bi);
                    } else if in_early_win {
                        let need = (fees_due_now + unpaid_int.max(0)).max(overdue_bills);
                        if amt_cents > need {
                            overdue_part = need;
                        }
                    }
                }
            }

            let mut rem = if overdue_part > 0 { overdue_part } else { amt_cents };
            let mut held_cash = if overdue_part > 0 { amt_cents - overdue_part } else { 0i64 };
            if overdue_part == 0
                && !settled_or_near_mob
                && early_win_check(next_bi)
            {
                if let Some(bi) = first_early_assessed_bi {
                    let need_step = (fees_due_now + unpaid_int.max(0)).max(bill_rem[bi]);
                    if rem > need_step {
                        held_cash = rem - need_step;
                        rem = need_step;
                    }
                }
            }
            let (mut alloc_fees, mut alloc_int, mut alloc_prin) = (0i64, 0i64, 0i64);
            let max_steps = due_dates.len() + 2;
            for step in 0..max_steps {
                if step > 0 {
                    if held_cash <= 0 {
                        break;
                    }
                    rem += held_cash;
                    held_cash = 0;
                    if bal == 0 || settled_or_near_mob || !early_win_check(next_bi) {
                        break;
                    }
                    let bi = next_bi;
                    let due_d = due_dates[bi];
                    next_bi += 1;
                    assess_one(bi, due_d, bal, bill_rem[bi], &mut unpaid_int, &mut last_assessed, &mut open_billed_prin)?;
                    if early_win_check(next_bi) {
                        let need_step = unpaid_int.max(0).max(bill_rem[bi]);
                        if rem > need_step {
                            held_cash = rem - need_step;
                            rem = need_step;
                        }
                    }
                }
                for f in &mut fee_states {
                    if rem <= 0 {
                        break;
                    }
                    if f.effective_date <= eff && f.waived_date.is_none_or(|w| eff < w) {
                        let due = (f.amount_cents - f.paid_cents).max(0);
                        let pf = rem.min(due);
                        f.paid_cents += pf;
                        alloc_fees += pf;
                        rem -= pf;
                    }
                }
                let pi = rem.min(unpaid_int.max(0));
                unpaid_int -= pi;
                alloc_int += pi;
                rem -= pi;

                let pp = rem.min(bal);
                bal -= pp;
                open_billed_prin = (open_billed_prin - pp).max(0).min(bal);
                alloc_prin += pp;
                rem -= pp;
            }
            // Issue #63: do NOT throw on closing payoff overpayment; report via field comparisons + toleranceCents!
            // Track bill satisfaction FIFO (matches evaluateServicingLoan for #55 early-window check!)
            let mut bill_budget = alloc_int + alloc_prin;
            let rem_before: Vec<i64> = bill_rem.clone();
            for r in &mut bill_rem {
                if bill_budget <= 0 {
                    break;
                }
                let take = bill_budget.min(*r);
                *r -= take;
                bill_budget -= take;
            }
            // Match #48 & #66 dated fee gap credit: cover due bills, or at most the FIRST upcoming bill (never skipping past an already-paid upcoming bill!)
            if alloc_fees > 0 {
                let mut fc = alloc_fees;
                let due_rem_before: i64 = due_dates
                    .iter()
                    .enumerate()
                    .filter(|&(_, &dy)| dy <= eff)
                    .map(|(i, _)| rem_before[i])
                    .sum();
                let cash_after_due = (amt_cents - due_rem_before).max(0);
                for (i, r) in bill_rem.iter_mut().enumerate() {
                    if fc <= 0 {
                        break;
                    }
                    if due_dates[i] <= eff {
                        if *r <= 0 {
                            continue;
                        }
                        let take = fc.min(*r);
                        *r -= take;
                        fc -= take;
                    } else if rem_before[i] > 0 {
                        if *r > 0 && cash_after_due >= rem_before[i] {
                            let take = fc.min(*r);
                            *r -= take;
                        }
                        break;
                    }
                }
            }
            if bal == 0 && unpaid_int <= 0 {
                paid_early = true;
            }
            out.push(ReconstructedPayment {
                id: p.id.clone(),
                date: eff.to_iso(),
                amount: cents_to_usd(amt_cents),
                expected: Posting {
                    interest: cents_to_usd(alloc_int),
                    fees: cents_to_usd(alloc_fees),
                    principal: cents_to_usd(alloc_prin),
                    balance: cents_to_usd(bal),
                },
            });
        }
        return Ok(out);
    }

    // AMORTIZED (scheduled-interest) path
    let convention = loan.convention.unwrap_or(DayCountConvention::Thirty360);
    let anchor_day = loan.due_day.unwrap_or(start_date.day);
    let mut due_dates: Vec<Ymd> = Vec::with_capacity(loan.term as usize);
    for period in 1..=loan.term {
        due_dates.push(start_date.add_months(period as i32, Some(anchor_day)));
    }

    // Preserve sub-basis-point rates (e.g. 7.125% = 0.07125)
    let eff_rate_fraction = loan
        .annual_rate_pct
        .map(|p| p / 100.0)
        .unwrap_or(loan.annual_interest_rate);
    let rate_nano = (eff_rate_fraction * 1_000_000_000.0).round() as i128;
    let exact_whole_bps = rate_nano % 100_000 == 0;
    let annual_rate_bps = (rate_nano / 100_000) as i64;

    let use_real_dates_solver = matches!(
        convention,
        DayCountConvention::Actual365
            | DayCountConvention::Actual360
            | DayCountConvention::ActualActual
    );

    let pmt = if let Some(cp) = loan.contract_payment_cents {
        cp
    } else if use_real_dates_solver {
        solve_level_payment_on_dates(
            principal_cents,
            base_rate_m,
            start_date,
            &due_dates,
            convention,
            Some(anchor_day),
            12,
            0,
        )
    } else if exact_whole_bps {
        crate::fixed_monthly::try_level_payment_cents(principal_cents, annual_rate_bps, loan.term)?
    } else if rate_nano == 0 {
        (principal_cents + loan.term as i64 - 1) / (loan.term as i64)
    } else {
        let r = eff_rate_fraction / 12.0;
        let n = loan.term as f64;
        let factor = (1.0 + r).powf(n);
        let raw = if factor.is_finite() {
            (principal_cents as f64) * (r * factor) / (factor - 1.0)
        } else {
            (principal_cents as f64) * r
        };
        if !raw.is_finite() || raw < 0.0 || raw > (i64::MAX as f64) {
            return Err("Level payment calculation overflowed finite bounds".into());
        }
        raw.round() as i64
    };

    #[derive(Clone)]
    struct BillState {
        opening_balance: i64,
        interest_rem: i64,
        fees_rem: i64,
        principal_rem: i64,
        paid_interest: i64,
        paid_principal: i64,
    }

    let mut bills: Vec<BillState> = Vec::with_capacity(loan.term as usize);
    let mut bal_sched = principal_cents;
    let mut deferred_int = 0i64;
    let mut prev_due = start_date;
    for (idx, &due) in due_dates.iter().enumerate() {
        let p = (idx + 1) as u32;
        let p_int = if convention == DayCountConvention::Thirty360
            && rounding_mode == RoundingMode::RoundHalfEven
            && loan.due_day.is_none()
        {
            if exact_whole_bps {
                crate::fixed_monthly::monthly_interest_cents(bal_sched, annual_rate_bps)
            } else {
                let num = (bal_sched as i128)
                    .checked_mul(rate_nano)
                    .ok_or_else(|| "Sub-bp monthly interest overflow".to_string())?;
                crate::i128_to_i64_checked(
                    crate::rounding::round_rational(num, 12_000_000_000i128, RoundingMode::RoundHalfEven),
                    "interestCents",
                )?
            }
        } else {
            try_interest_cents_exact(
                bal_sched,
                base_rate_m,
                prev_due,
                due,
                convention,
                rounding_mode,
                Some(anchor_day),
                12,
            )?
        };
        let total_int = checked_add_i64(p_int, deferred_int, "verifyBillInterest")?;
        let (int_c, prin_c) = if p == loan.term {
            deferred_int = 0;
            (total_int, bal_sched)
        } else {
            let ib = total_int.min(pmt.max(0));
            deferred_int = total_int - ib;
            (ib, (pmt - ib).max(0).min(bal_sched))
        };
        bills.push(BillState {
            opening_balance: bal_sched,
            interest_rem: int_c,
            fees_rem: 0,
            principal_rem: prin_c,
            paid_interest: 0,
            paid_principal: 0,
        });
        bal_sched = (bal_sched - prin_c).max(0);
        prev_due = due;
    }

    let mut balance_cents = principal_cents;
    let mut out = Vec::with_capacity(deposits.len());

    for (eff, p, amt_cents) in deposits {
        let mut remaining = amt_cents;
        let mut alloc_interest = 0i64;
        let mut alloc_fees = 0i64;
        let mut alloc_principal = 0i64;

        if p.principal_only {
            let ap = remaining.min(balance_cents);
            alloc_principal = ap;
            let mut trim = ap;
            for bill in bills.iter_mut().rev() {
                if trim <= 0 {
                    break;
                }
                let take = trim.min(bill.principal_rem);
                bill.principal_rem -= take;
                trim -= take;
            }
            balance_cents -= alloc_principal;
            out.push(ReconstructedPayment {
                id: p.id.clone(),
                date: eff.to_iso(),
                amount: cents_to_usd(amt_cents),
                expected: Posting {
                    interest: 0.0,
                    fees: 0.0,
                    principal: cents_to_usd(alloc_principal),
                    balance: cents_to_usd(balance_cents),
                },
            });
            continue;
        }

        // Issue #70: Early payoff check on AMORTIZED loans (matches evaluateServicingLoan)
        if balance_cents > 0 {
            let mut fees_due_now = 0i64;
            for f in &fee_states {
                if f.effective_date <= eff && f.waived_date.is_none_or(|w| eff < w) {
                    fees_due_now = checked_add_i64(
                        fees_due_now,
                        (f.amount_cents - f.paid_cents).max(0),
                        "verifyAmortFeesDue",
                    )?;
                }
            }
            let mut due_int_now = 0i64;
            let mut last_due_le_eff: Option<Ymd> = None;
            let mut last_billed_idx: Option<usize> = None;
            let mut future_prepaid_int = 0i64;
            for (idx, bill) in bills.iter().enumerate() {
                if due_dates[idx] <= eff {
                    fees_due_now = checked_add_i64(fees_due_now, bill.fees_rem, "verifyAmortBillFeesDue")?;
                    due_int_now = checked_add_i64(due_int_now, bill.interest_rem, "verifyAmortBillIntDue")?;
                    last_due_le_eff = Some(due_dates[idx]);
                    last_billed_idx = Some(idx);
                } else {
                    // Track any future bill interest already paid early
                    future_prepaid_int = checked_add_i64(future_prepaid_int, bill.paid_interest, "verifyAmortPrepaidInt")?;
                }
            }
            let anchor_from = last_due_le_eff.unwrap_or(start_date);
            let mut future_prepaid_prin = 0i64;
            for (idx, bill) in bills.iter().enumerate() {
                if due_dates[idx] > eff {
                    future_prepaid_prin = checked_add_i64(future_prepaid_prin, bill.paid_principal, "verifyAmortPrepaidPrin")?;
                }
            }
            let next_bill_idx = last_billed_idx.map_or(0, |i| i + 1);
            let stub_basis = bills
                .get(next_bill_idx)
                .filter(|b| b.opening_balance > 0)
                .map(Ok)
                .map_or_else(
                    || checked_add_i64(balance_cents, future_prepaid_prin, "verifyAmortStubBasis"),
                    |r| r.map(|b| b.opening_balance),
                )?;
            let (stub_net, excess_prepaid_int) = if eff > anchor_from && stub_basis > 0 {
                let sg = try_interest_cents_exact(
                    stub_basis,
                    base_rate_m,
                    anchor_from,
                    eff,
                    convention,
                    rounding_mode,
                    Some(anchor_day),
                    12,
                )?;
                let off = sg.min(future_prepaid_int);
                (sg - off, future_prepaid_int - off)
            } else {
                (0, future_prepaid_int)
            };
            let eff_rem_prin = (balance_cents - excess_prepaid_int).max(0);
            let total_int_needed = checked_add_i64(due_int_now, stub_net, "verifyAmortPayoffInt")?;
            let payoff_needed = checked_add_i64(
                checked_add_i64(fees_due_now, total_int_needed, "verifyAmortPayoffNeed")?,
                eff_rem_prin,
                "verifyAmortPayoffNeed",
            )?;

            if remaining >= payoff_needed {
                // Close loan cleanly: pay fees -> earned interest to date -> principal
                for f in &mut fee_states {
                    if remaining <= 0 {
                        break;
                    }
                    if f.effective_date <= eff && f.waived_date.is_none_or(|w| eff < w) {
                        let due = (f.amount_cents - f.paid_cents).max(0);
                        let pf = remaining.min(due);
                        f.paid_cents += pf;
                        alloc_fees += pf;
                        remaining -= pf;
                    }
                }
                for (idx, bill) in bills.iter_mut().enumerate() {
                    if due_dates[idx] <= eff && bill.fees_rem > 0 {
                        let pf = remaining.min(bill.fees_rem);
                        bill.fees_rem -= pf;
                        alloc_fees += pf;
                        remaining -= pf;
                    }
                }
                let pi = remaining.min(total_int_needed);
                alloc_interest += pi;
                remaining -= pi;
                let pp = remaining.min(eff_rem_prin);
                alloc_principal += pp;
                for bill in &mut bills {
                    bill.fees_rem = 0;
                    bill.interest_rem = 0;
                    bill.principal_rem = 0;
                }
                balance_cents = 0;
                out.push(ReconstructedPayment {
                    id: p.id.clone(),
                    date: eff.to_iso(),
                    amount: cents_to_usd(amt_cents),
                    expected: Posting {
                        interest: cents_to_usd(alloc_interest),
                        fees: cents_to_usd(alloc_fees),
                        principal: cents_to_usd(alloc_principal),
                        balance: 0.0,
                    },
                });
                continue;
            }
        }

        // Collect dated fees due on or before `eff` first
        for f in &mut fee_states {
            if remaining <= 0 {
                break;
            }
            if f.effective_date <= eff && f.waived_date.is_none_or(|w| eff < w) {
                let due = (f.amount_cents - f.paid_cents).max(0);
                let pf = remaining.min(due);
                f.paid_cents += pf;
                alloc_fees += pf;
                remaining -= pf;
            }
        }

        // FIFO across bills: Fees -> Interest -> Principal
        for bill in &mut bills {
            if remaining <= 0 {
                break;
            }
            if bill.fees_rem == 0 && bill.interest_rem == 0 && bill.principal_rem == 0 {
                continue;
            }
            let pay_fees = remaining.min(bill.fees_rem);
            bill.fees_rem -= pay_fees;
            alloc_fees += pay_fees;
            remaining -= pay_fees;

            let pay_int = remaining.min(bill.interest_rem);
            bill.interest_rem -= pay_int;
            bill.paid_interest += pay_int;
            alloc_interest += pay_int;
            remaining -= pay_int;

            let pay_prin = remaining.min(bill.principal_rem);
            bill.principal_rem -= pay_prin;
            bill.paid_principal += pay_prin;
            alloc_principal += pay_prin;
            remaining -= pay_prin;
        }

        // Issue #63: do NOT throw on closing payoff overpayment; report via field comparisons + toleranceCents!
        balance_cents -= alloc_principal;
        out.push(ReconstructedPayment {
            id: p.id.clone(),
            date: eff.to_iso(),
            amount: cents_to_usd(amt_cents),
            expected: Posting {
                interest: cents_to_usd(alloc_interest),
                fees: cents_to_usd(alloc_fees),
                principal: cents_to_usd(alloc_principal),
                balance: cents_to_usd(balance_cents),
            },
        });
    }

    Ok(out)
}

pub fn verify_loan(case: &LoanCase, as_of: &str) -> Result<VerifiedLoan, String> {
    let mut ids = HashSet::new();
    for p in &case.loan.payments {
        ids.insert(p.id.as_str());
    }
    if ids.len() != case.loan.payments.len() {
        return Err(format!("{} needs unique payment IDs", case.loan.id));
    }
    if case.reported.len() != ids.len() || ids.iter().any(|id| !case.reported.contains_key(*id)) {
        return Err(format!("{} needs one servicing record per payment", case.loan.id));
    }

    let tol_c = case.loan.tolerance_cents.unwrap_or(0);
    if !(0..=crate::MAX_MONETARY_CENTS).contains(&tol_c) {
        return Err(format!("{} toleranceCents out of range", case.loan.id));
    }

    let replayed = reconstruct_loan(&case.loan, as_of)?;
    let mut rows = Vec::with_capacity(replayed.len());

    for payment in replayed {
        let actual = case
            .reported
            .get(&payment.id)
            .ok_or_else(|| format!("{} missing reported record for {}", case.loan.id, payment.id))?;
        let pairs = [
            ("interest", payment.expected.interest, actual.interest),
            ("fees", payment.expected.fees, actual.fees),
            ("principal", payment.expected.principal, actual.principal),
            ("balance", payment.expected.balance, actual.balance),
        ];
        let mut comparisons = Vec::with_capacity(4);
        let mut changes = Vec::new();
        for (field, exp, rep) in pairs {
            let exp_c = usd_to_cents(exp, &format!("{}/{} expected {}", case.loan.id, payment.id, field))?;
            let rep_c = usd_to_cents(rep, &format!("{}/{} {}", case.loan.id, payment.id, field))?;
            let delta_c = checked_sub_i64(rep_c, exp_c, "comparison.delta")?;
            let delta = cents_to_usd(delta_c);
            let comp = FieldComparison {
                field: field.into(),
                expected: cents_to_usd(exp_c),
                reported: cents_to_usd(rep_c),
                delta,
            };
            if delta_c.abs() > tol_c {
                changes.push(comp.clone());
            }
            comparisons.push(comp);
        }
        rows.push(VerifiedRow {
            id: payment.id,
            date: payment.date,
            amount: payment.amount,
            comparisons,
            changes,
        });
    }

    if rows.len() != ids.len() {
        return Err(format!("{} could not replay all payments", case.loan.id));
    }

    let first_idx = rows.iter().position(|r| !r.changes.is_empty());
    let first_difference = first_idx.map(|i| rows[i].clone());
    // Issue #25: support 0-payment loans cleanly without throwing or panicking!
    let ending_balance = if let Some(last_row) = rows.last() {
        last_row
            .comparisons
            .iter()
            .find(|c| c.field == "balance")
            .unwrap()
            .clone()
    } else {
        let orig_c = usd_to_cents(case.loan.loan_amount, &case.loan.id)?;
        let orig = cents_to_usd(orig_c);
        FieldComparison {
            field: "balance".into(),
            expected: orig,
            reported: orig,
            delta: 0.0,
        }
    };

    let known_seed = match (&case.seed, first_idx) {
        (Some(seed), Some(idx)) if seed.amount > 0.0 && rows[idx].id == seed.payment_id => {
            let seed_c = usd_to_cents(seed.amount, "seed").unwrap_or(-1);
            rows[idx..].iter().enumerate().all(|(rel, row)| {
                let has_delta = |field: &str, target_c: i64| -> bool {
                    row.changes.iter().any(|c| {
                        c.field == field && (c.delta * 100.0).round() as i64 == target_c
                    })
                };
                if !has_delta("balance", seed_c) {
                    return false;
                }
                if rel > 0 {
                    return row.changes.len() == 1;
                }
                row.changes.len() == 3
                    && has_delta(&seed.field, seed_c)
                    && has_delta("principal", -seed_c)
            })
        }
        _ => false,
    };

    Ok(VerifiedLoan {
        core_version: format!("twinpencils-core {}", env!("CARGO_PKG_VERSION")),
        loan: case.loan.clone(),
        rows,
        first_difference,
        seed: if known_seed { case.seed.clone() } else { None },
        ending_balance_delta: ending_balance.delta,
        ending_balance,
    })
}

/// Checked portfolio dashboard aggregation failing closed on i64 overflow or non-finite USD totals.
pub fn try_dashboard_totals(results: &[VerifiedLoan]) -> Result<DashboardTotals, String> {
    let mut movements: BTreeMap<String, i64> = BTreeMap::new();
    let mut expected_c = 0i64;
    let mut reported_c = 0i64;
    let mut receipts = 0usize;
    let mut received_c = 0i64;
    let mut principal_c = 0i64;
    let mut interest_c = 0i64;
    let mut fees_c = 0i64;

    for r in results {
        expected_c = checked_add_i64(
            expected_c,
            usd_to_cents_safe(r.ending_balance.expected, "endingBalance.expected")?,
            "dashboard.expected",
        )?;
        reported_c = checked_add_i64(
            reported_c,
            usd_to_cents_safe(r.ending_balance.reported, "endingBalance.reported")?,
            "dashboard.reported",
        )?;
        let mut previous = 0i64;
        for row in &r.rows {
            receipts += 1;
            received_c = checked_add_i64(
                received_c,
                usd_to_cents_safe(row.amount, "row.amount")?,
                "dashboard.received",
            )?;
            if !row.date.is_ascii() || row.date.len() < 7 {
                return Err(format!("Invalid row date in dashboard_totals: {}", row.date));
            }
            let month = row.date[0..7].to_string();
            for line in &row.comparisons {
                let exp = usd_to_cents_safe(line.expected, "comparison.expected")?;
                match line.field.as_str() {
                    "principal" => {
                        principal_c = checked_add_i64(principal_c, exp, "dashboard.principal")?;
                    }
                    "interest" => {
                        interest_c = checked_add_i64(interest_c, exp, "dashboard.interest")?;
                    }
                    "fees" => {
                        fees_c = checked_add_i64(fees_c, exp, "dashboard.fees")?;
                    }
                    "balance" => {
                        let gap_raw = usd_to_cents_safe(line.delta, "comparison.delta")?;
                        let gap = gap_raw
                            .checked_abs()
                            .ok_or_else(|| "dashboard.gap overflowed i64".to_string())?;
                        let diff = checked_sub_i64(gap, previous, "dashboard.gapDelta")?;
                        let entry = movements.entry(month.clone()).or_insert(0);
                        *entry = checked_add_i64(*entry, diff, "dashboard.monthMovement")?;
                        previous = gap;
                    }
                    _ => {}
                }
            }
        }
    }

    let mut running = 0i64;
    let mut history = Vec::with_capacity(movements.len());
    for (month, delta) in movements {
        running = checked_add_i64(running, delta, "dashboard.runningGap")?;
        history.push(GapHistoryPoint {
            month,
            gap: cents_to_usd(running),
        });
    }

    Ok(DashboardTotals {
        expected: cents_to_usd(expected_c),
        reported: cents_to_usd(reported_c),
        receipts,
        received: cents_to_usd(received_c),
        principal: cents_to_usd(principal_c),
        interest: cents_to_usd(interest_c),
        fees: cents_to_usd(fees_c),
        history,
    })
}

pub fn dashboard_totals(results: &[VerifiedLoan]) -> DashboardTotals {
    try_dashboard_totals(results).expect("dashboard_totals arithmetic overflow")
}

/// Verifies a portfolio of loans, isolating individual loan errors into `report.errors`
/// so one bad record never aborts the rest of the portfolio (#25).
pub fn verify_portfolio(cases: &[LoanCase], as_of: &str) -> Result<PortfolioReport, String> {
    let _ = Ymd::parse(as_of).ok_or_else(|| format!("Invalid asOf date: {}", as_of))?;
    let mut seen = HashSet::new();
    for entry in cases {
        if !seen.insert(entry.loan.id.as_str()) {
            return Err("Duplicate loan ID".into());
        }
    }
    let mut results = Vec::with_capacity(cases.len());
    let mut errors = Vec::new();
    let mut flagged = 0usize;
    let mut matched = 0usize;
    let mut affected_c = 0i64;
    let mut largest_diff_c = 0i64;

    for entry in cases {
        match verify_loan(entry, as_of) {
            Ok(verified) => {
                if verified.first_difference.is_some() {
                    flagged += 1;
                } else {
                    matched += 1;
                }
                let delta_c = usd_to_cents_safe(verified.ending_balance_delta, "endingBalanceDelta")?
                    .checked_abs()
                    .ok_or_else(|| "portfolio.affected overflowed i64".to_string())?;
                if delta_c > largest_diff_c {
                    largest_diff_c = delta_c;
                }
                affected_c = checked_add_i64(affected_c, delta_c, "portfolio.affected")?;
                results.push(verified);
            }
            Err(err) => {
                errors.push(PortfolioLoanError {
                    loan_id: entry.loan.id.clone(),
                    error: err,
                });
            }
        }
    }
    let totals = try_dashboard_totals(&results)?;
    Ok(PortfolioReport {
        core_version: format!("twinpencils-core {}", env!("CARGO_PKG_VERSION")),
        as_of: as_of.into(),
        checked: cases.len(),
        matched,
        largest_difference: cents_to_usd(largest_diff_c),
        results,
        errors,
        flagged,
        affected: cents_to_usd(affected_c),
        totals,
    })
}

// ==================== ISSUE #38 IMPLEMENTATION ====================

#[derive(Clone, Copy, PartialEq, Eq)]
struct SplitCents {
    fees: i64,
    interest: i64,
    principal: i64,
    balance: i64,
}

#[allow(clippy::too_many_arguments)]
fn compute_single_step_split(
    bal: i64,
    unpaid_int: i64,
    cursor: Ymd,
    eff: Ymd,
    amt_cents: i64,
    fee_owed: i64,
    base_rate_m: i64,
    rate_changes: &[(Ymd, i64)],
    convention: DayCountConvention,
    rounding_mode: RoundingMode,
    anchor_day: u8,
    use_monthly_30_360: bool,
    principal_only: bool,
) -> Result<(SplitCents, i64), String> {
    let accrued = if bal <= 0 {
        0
    } else if use_monthly_30_360 {
        let rate_m = rate_changes
            .iter()
            .rev()
            .find(|(d, _)| *d <= eff)
            .map(|(_, r)| *r)
            .unwrap_or(base_rate_m);
        let num = (bal as i128)
            .checked_mul(rate_m as i128)
            .ok_or_else(|| "monthly interest overflow".to_string())?;
        crate::i128_to_i64_checked(
            crate::rounding::round_rational(num, 12_000_000i128, rounding_mode),
            "monthlyInterestCents",
        )?
    } else if eff > cursor {
        let (acc, _) = accrue_across_rates_exact(
            bal,
            cursor,
            eff,
            base_rate_m,
            rate_changes,
            convention,
            rounding_mode,
            Some(anchor_day),
            12,
            None,
            None,
        )?;
        acc
    } else {
        0
    };
    let total_int = checked_add_i64(unpaid_int, accrued, "explainTotalInt")?;
    if principal_only {
        let pp = amt_cents.min(bal);
        let next_bal = (bal - pp).max(0);
        return Ok((
            SplitCents {
                fees: 0,
                interest: 0,
                principal: pp,
                balance: next_bal,
            },
            total_int,
        ));
    }
    let mut rem = amt_cents;
    let pf = rem.min(fee_owed.max(0));
    rem -= pf;
    let pi = rem.min(total_int);
    let next_unpaid_int = total_int - pi;
    rem -= pi;
    let pp = rem.min(bal);
    let next_bal = (bal - pp).max(0);
    Ok((
        SplitCents {
            fees: pf,
            interest: pi,
            principal: pp,
            balance: next_bal,
        },
        next_unpaid_int,
    ))
}

/// Forensic root-cause analyzer for a single loan (#38).
///
/// Rules:
/// 1. Only lists a cause when it reproduces the reported split to the exact cent.
/// 2. Continues from the reported balance after each difference so later divergences are isolated.
/// 3. Ranks multiple matching causes by how many later payments they also explain.
/// 4. Distinguishes contract/servicer mismatches (`EXPECTED_CONTRACT`) from missing input gaps (`INPUT_INCOMPLETE`).
pub fn explain_loan_differences(
    case: &LoanCase,
    as_of: &str,
) -> Result<LoanDifferenceExplanation, String> {
    let current_date = Ymd::parse(as_of).ok_or_else(|| format!("Invalid asOf date: {}", as_of))?;
    let start_date = Ymd::parse(&case.loan.start_date)
        .ok_or_else(|| format!("Invalid startDate: {}", case.loan.start_date))?;
    let principal_cents = usd_to_cents(case.loan.loan_amount, &case.loan.id)?;
    if principal_cents <= 0 {
        return Err(format!("{} needs a positive loan amount", case.loan.id));
    }
    let base_rate_m = loan_rate_millionths(&case.loan)?;
    let tol_c = case.loan.tolerance_cents.unwrap_or(0);
    if !(0..=crate::MAX_MONETARY_CENTS).contains(&tol_c) {
        return Err(format!("{} toleranceCents out of range", case.loan.id));
    }
    let rate_changes = parse_rate_changes(&case.loan.rate_changes)?;
    let mut fee_states = parse_verify_fees(&case.loan.fees)?;

    let billing_model = case.loan.billing_model.unwrap_or(BillingModel::Amortized);
    let default_conv = match billing_model {
        BillingModel::DailySimpleInterest => DayCountConvention::Actual365,
        BillingModel::Amortized | BillingModel::MonthlyOnBalance => DayCountConvention::Thirty360,
    };
    let convention = case.loan.convention.unwrap_or(default_conv);
    let rounding_mode = case.loan.rounding_mode.unwrap_or(RoundingMode::RoundHalfEven);
    let anchor_day = case.loan.due_day.unwrap_or(start_date.day);
    let expected_monthly_30_360 = billing_model == BillingModel::MonthlyOnBalance
        || (billing_model == BillingModel::Amortized && convention == DayCountConvention::Thirty360);

    // Sort and validate payments + reported postings
    let mut steps: Vec<(Ymd, &LoanPayment, i64, SplitCents)> = Vec::with_capacity(case.loan.payments.len());
    let mut seen_ids = HashSet::new();
    for p in &case.loan.payments {
        if !seen_ids.insert(p.id.as_str()) {
            return Err(format!("{} needs unique payment IDs", case.loan.id));
        }
        let amt = usd_to_cents(p.amount, &format!("{}/{}", case.loan.id, p.id))?;
        if amt <= 0 {
            return Err(format!("{}/{} needs a positive payment", case.loan.id, p.id));
        }
        let eff = Ymd::parse(&p.date).ok_or_else(|| format!("{}/{} has invalid date", case.loan.id, p.id))?;
        if eff > current_date {
            return Err(format!("{}/{} is after {}", case.loan.id, p.id, as_of));
        }
        let rep = case
            .reported
            .get(&p.id)
            .ok_or_else(|| format!("{} missing reported record for {}", case.loan.id, p.id))?;
        let rep_split = SplitCents {
            fees: usd_to_cents(rep.fees, "reported.fees")?,
            interest: usd_to_cents(rep.interest, "reported.interest")?,
            principal: usd_to_cents(rep.principal, "reported.principal")?,
            balance: usd_to_cents(rep.balance, "reported.balance")?,
        };
        steps.push((eff, p, amt, rep_split));
    }
    steps.sort_by_key(|(d, _, _, _)| *d);

    let verified = verify_loan(case, as_of)?;
    let verified_by_id: HashMap<&str, &VerifiedRow> = verified
        .rows
        .iter()
        .map(|r| (r.id.as_str(), r))
        .collect();
    let ending_balance_delta_cents =
        usd_to_cents_safe(verified.ending_balance_delta, "endingBalanceDelta")?;

    let mut bal = principal_cents;
    let mut unpaid_int = 0i64;
    let mut cursor = start_date;
    let mut differences: Vec<ExplainedDifference> = Vec::new();

    // Helper to count how many later steps match a single alternative hypothesis (continuing from reported balance!)
    #[allow(clippy::too_many_arguments)]
    let count_later_matches = |start_idx: usize,
                               alt_conv: DayCountConvention,
                               alt_monthly: bool,
                               alt_round: RoundingMode,
                               day_shift: i64,
                               alt_base_rate_m: i64,
                               alt_rates: &[(Ymd, i64)],
                               skip_fees: bool,
                               extra_day_each_period: bool,
                               ignore_principal_only: bool|
     -> usize {
        let mut matched = 0usize;
        let mut l_bal = steps[start_idx].3.balance;
        let mut l_cursor = steps[start_idx].0;
        let mut l_unpaid_int = 0i64;
        for &(l_eff, l_p, l_amt, l_rep) in steps.iter().skip(start_idx + 1) {
            let shifted_eff = if extra_day_each_period {
                l_eff.add_days(1)
            } else {
                l_eff.add_days(day_shift)
            };
            let f_owed = if skip_fees { 0 } else { l_rep.fees };
            let l_po = if ignore_principal_only {
                false
            } else {
                l_p.principal_only
            };
            if let Ok((cand, next_ui)) = compute_single_step_split(
                l_bal,
                l_unpaid_int,
                l_cursor,
                shifted_eff,
                l_amt,
                f_owed,
                alt_base_rate_m,
                alt_rates,
                alt_conv,
                alt_round,
                anchor_day,
                alt_monthly,
                l_po,
            ) {
                if cand == l_rep {
                    matched += 1;
                }
                l_unpaid_int = next_ui;
            }
            l_bal = l_rep.balance;
            l_cursor = l_eff;
        }
        matched
    };

    for idx in 0..steps.len() {
        let (eff, p, amt_cents, rep) = steps[idx];
        let mut fee_owed_now = 0i64;
        for f in &fee_states {
            if f.effective_date <= eff && f.waived_date.is_none_or(|w| eff < w) {
                fee_owed_now += (f.amount_cents - f.paid_cents).max(0);
            }
        }

        let (non_po_exp, next_ui_step) = compute_single_step_split(
            bal,
            unpaid_int,
            cursor,
            eff,
            amt_cents,
            fee_owed_now,
            base_rate_m,
            &rate_changes,
            convention,
            rounding_mode,
            anchor_day,
            expected_monthly_30_360,
            false,
        )?;

        // #254: Drive expected splits, differing fields, and deltas directly from verify_loan
        // so explainLoanDifferences and verifyLoan never disagree.
        let vrow = verified_by_id
            .get(p.id.as_str())
            .ok_or_else(|| format!("{} missing verified row for {}", case.loan.id, p.id))?;
        let comp_val = |field: &str| -> Result<(i64, i64), String> {
            let c = vrow
                .comparisons
                .iter()
                .find(|c| c.field == field)
                .ok_or_else(|| format!("{} missing comparison field {}", p.id, field))?;
            Ok((
                usd_to_cents_safe(c.expected, "expected")?,
                usd_to_cents_safe(c.reported, "reported")?,
            ))
        };
        let (exp_fees, _) = comp_val("fees")?;
        let (exp_int, _) = comp_val("interest")?;
        let (exp_prin, _) = comp_val("principal")?;
        let (exp_bal, _) = comp_val("balance")?;
        let exp = SplitCents {
            fees: exp_fees,
            interest: exp_int,
            principal: exp_prin,
            balance: exp_bal,
        };
        let next_ui = if p.principal_only {
            checked_add_i64(non_po_exp.interest, next_ui_step, "explainTotalInt")?
        } else {
            next_ui_step
        };

        let differs = !vrow.changes.is_empty();

        if differs {
            let later_payments = steps.len().saturating_sub(idx + 1);
            let mut causes: Vec<DifferenceCause> = Vec::new();
            let mut supported_side = "EXPECTED_CONTRACT".to_string();

            // Primary differing field directly from verify_loan's flagged changes
            let primary = vrow
                .changes
                .iter()
                .find(|c| c.field == "fees")
                .or_else(|| vrow.changes.iter().find(|c| c.field == "interest"))
                .or_else(|| vrow.changes.iter().find(|c| c.field == "principal"))
                .unwrap_or(&vrow.changes[0]);
            let field_name = primary.field.as_str();
            let exp_val = usd_to_cents_safe(primary.expected, "expected")?;
            let rep_val = usd_to_cents_safe(primary.reported, "reported")?;

            // Detect principalOnly ignored on reported posting (#254, #265)
            if p.principal_only && non_po_exp == rep {
                let later = count_later_matches(
                    idx,
                    convention,
                    expected_monthly_30_360,
                    rounding_mode,
                    0,
                    base_rate_m,
                    &rate_changes,
                    false,
                    false,
                    true,
                );
                causes.push(DifferenceCause {
                    code: "PRINCIPAL_ONLY_IGNORED".into(),
                    detail: "Payment was marked principalOnly, but the reported posting applied fees/interest first.".into(),
                    later_payments_explained: later,
                    later_payments,
                });
            }

            // Rule 5: Detect input limitation (e.g., reported fee when no dated fees were given)
            if rep.fees > 0 && case.loan.fees.is_empty() {
                supported_side = "INPUT_INCOMPLETE".into();
                causes.push(DifferenceCause {
                    code: "INPUT_LIMITATION".into(),
                    detail: format!(
                        "Reported payment collected {}¢ in fees, but no dated fees were supplied in loan.fees.",
                        rep.fees
                    ),
                    later_payments_explained: 0,
                    later_payments,
                });
            }

            // 1. DAY_COUNT hypotheses (#88): try EVERY day count (do NOT stop at first match!) and let ranking decide
            let mut dc_candidates: Vec<(DayCountConvention, bool, String)> = Vec::new();
            if !expected_monthly_30_360 {
                dc_candidates.push((
                    DayCountConvention::Thirty360,
                    true,
                    "One month as 30/360 (1/12 year fraction)".into(),
                ));
            }
            for &alt_c in &DayCountConvention::ALL {
                if alt_c == convention && !expected_monthly_30_360 {
                    continue;
                }
                dc_candidates.push((
                    alt_c,
                    false,
                    format!("Day count {:?} instead of {:?}", alt_c, convention),
                ));
            }
            for (alt_c, alt_monthly, label) in dc_candidates {
                if let Ok((cand, _)) = compute_single_step_split(
                    bal,
                    unpaid_int,
                    cursor,
                    eff,
                    amt_cents,
                    fee_owed_now,
                    base_rate_m,
                    &rate_changes,
                    alt_c,
                    rounding_mode,
                    anchor_day,
                    alt_monthly,
                    p.principal_only,
                ) {
                    if cand == rep {
                        let later = count_later_matches(
                            idx,
                            alt_c,
                            alt_monthly,
                            rounding_mode,
                            0,
                            base_rate_m,
                            &rate_changes,
                            false,
                            false,
                            false,
                        );
                        causes.push(DifferenceCause {
                            code: "DAY_COUNT".into(),
                            detail: label,
                            later_payments_explained: later,
                            later_payments,
                        });
                    }
                }
            }

            // 1b. BOTH_ENDPOINTS_INCLUSIVE (#88): first and last day both counted (+1 extra day every period)
            if !expected_monthly_30_360 && eff >= cursor {
                if let Ok((cand, _)) = compute_single_step_split(
                    bal,
                    unpaid_int,
                    cursor,
                    eff.add_days(1),
                    amt_cents,
                    fee_owed_now,
                    base_rate_m,
                    &rate_changes,
                    convention,
                    rounding_mode,
                    anchor_day,
                    false,
                    p.principal_only,
                ) {
                    if cand == rep {
                        let later = count_later_matches(
                            idx,
                            convention,
                            false,
                            rounding_mode,
                            0,
                            base_rate_m,
                            &rate_changes,
                            false,
                            true,
                            false,
                        );
                        if later > 0 || later_payments == 0 {
                            causes.push(DifferenceCause {
                                code: "BOTH_ENDPOINTS_INCLUSIVE".into(),
                                detail: "Both start and end dates counted (+1 extra day per period)".into(),
                                later_payments_explained: later,
                                later_payments,
                            });
                        }
                    }
                }
            }

            // 2. PAYMENT_DATE hypotheses (#88): shifted -31..=+31 days (check one-off shift AND systematic shift)
            let mut best_pmt_date: Option<(i64, Ymd, usize)> = None;
            for abs_off in 1i64..=31i64 {
                for sign in [1i64, -1i64] {
                    let offset = abs_off * sign;
                    let alt_eff = eff.add_days(offset);
                    if alt_eff < cursor {
                        continue;
                    }
                    if let Ok((cand, _)) = compute_single_step_split(
                        bal,
                        unpaid_int,
                        cursor,
                        alt_eff,
                        amt_cents,
                        fee_owed_now,
                        base_rate_m,
                        &rate_changes,
                        convention,
                        rounding_mode,
                        anchor_day,
                        false,
                        p.principal_only,
                    ) {
                        if cand == rep {
                            // Check if a one-off shift on THIS payment alone explains subsequent step(s)
                            let mut one_off_later = 0usize;
                            if idx + 1 < steps.len() {
                                let (n_eff, n_p, n_amt, n_rep) = steps[idx + 1];
                                if let Ok((nc, _)) = compute_single_step_split(
                                    rep.balance,
                                    0,
                                    alt_eff,
                                    n_eff,
                                    n_amt,
                                    n_rep.fees,
                                    base_rate_m,
                                    &rate_changes,
                                    convention,
                                    rounding_mode,
                                    anchor_day,
                                    false,
                                    n_p.principal_only,
                                ) {
                                    if nc == n_rep {
                                        one_off_later = 1;
                                        // Count remaining unshifted matches too
                                        for k in (idx + 2)..steps.len() {
                                            let (k_eff, k_p, k_amt, k_rep) = steps[k];
                                            if let Ok((kc, _)) = compute_single_step_split(
                                                steps[k - 1].3.balance,
                                                0,
                                                steps[k - 1].0,
                                                k_eff,
                                                k_amt,
                                                k_rep.fees,
                                                base_rate_m,
                                                &rate_changes,
                                                convention,
                                                rounding_mode,
                                                anchor_day,
                                                false,
                                                k_p.principal_only,
                                            ) {
                                                if kc == k_rep {
                                                    one_off_later += 1;
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            let sys_later = if offset.abs() <= 5 {
                                // Only treat <=5d shift as potentially systematic; larger shifts are one-off delays
                                count_later_matches(
                                    idx,
                                    convention,
                                    false,
                                    rounding_mode,
                                    offset,
                                    base_rate_m,
                                    &rate_changes,
                                    false,
                                    false,
                                    false,
                                )
                            } else {
                                0
                            };
                            let later = one_off_later.max(sys_later);
                            let replace = match best_pmt_date {
                                None => true,
                                Some((prev_off, _, prev_later)) => {
                                    later > prev_later
                                        || (later == prev_later && offset.abs() < prev_off.abs())
                                }
                            };
                            if replace {
                                best_pmt_date = Some((offset, alt_eff, later));
                            }
                        }
                    }
                }
            }
            if let Some((offset, alt_eff, later)) = best_pmt_date {
                let dir = if offset > 0 { "late" } else { "early" };
                let abs_d = offset.abs();
                causes.push(DifferenceCause {
                    code: "PAYMENT_DATE".into(),
                    detail: format!(
                        "Credited {} day{} {} ({} instead of {})",
                        abs_d,
                        if abs_d == 1 { "" } else { "s" },
                        dir,
                        alt_eff,
                        eff
                    ),
                    later_payments_explained: later,
                    later_payments,
                });
            }

            // 3. RATE_CHANGE_MISSED & RATE_CHANGE_DATE hypotheses (#88)
            if !rate_changes.is_empty() {
                // 3a. RATE_CHANGE_MISSED: test omitting each rate change (old rate kept in force)
                for rc_i in 0..rate_changes.len() {
                    let orig_d = rate_changes[rc_i].0;
                    if orig_d > eff {
                        continue;
                    }
                    let mut omitted = rate_changes.clone();
                    omitted.remove(rc_i);
                    if let Ok((cand, _)) = compute_single_step_split(
                        bal,
                        unpaid_int,
                        cursor,
                        eff,
                        amt_cents,
                        fee_owed_now,
                        base_rate_m,
                        &omitted,
                        convention,
                        rounding_mode,
                        anchor_day,
                        expected_monthly_30_360,
                        p.principal_only,
                    ) {
                        if cand == rep {
                            let later = count_later_matches(
                                idx,
                                convention,
                                expected_monthly_30_360,
                                rounding_mode,
                                0,
                                base_rate_m,
                                &omitted,
                                false,
                                false,
                                false,
                            );
                            causes.push(DifferenceCause {
                                code: "RATE_CHANGE_MISSED".into(),
                                detail: format!(
                                    "Rate change on {} ({:.3}%) was not applied (prior rate kept)",
                                    orig_d,
                                    (rate_changes[rc_i].1 as f64) / 10_000.0
                                ),
                                later_payments_explained: later,
                                later_payments,
                            });
                        }
                    }
                }

                // 3b. RATE_CHANGE_DATE: search all days in [min(cursor, orig_d-31)..=max(eff, orig_d+31)]
                let mut best_rc_date: Option<(i64, Ymd, Ymd, usize)> = None;
                for rc_i in 0..rate_changes.len() {
                    let orig_d = rate_changes[rc_i].0;
                    let search_start = cursor.min(orig_d.add_days(-31));
                    let search_end = eff.max(orig_d.add_days(31));
                    let span = search_start.days_between(search_end).min(120);
                    for step_off in 0..=span {
                        let shifted_d = search_start.add_days(step_off);
                        if shifted_d == orig_d {
                            continue;
                        }
                        let mut alt_rc = rate_changes.clone();
                        alt_rc[rc_i].0 = shifted_d;
                        alt_rc.sort_by_key(|(d, _)| *d);
                        if let Ok((cand, _)) = compute_single_step_split(
                            bal,
                            unpaid_int,
                            cursor,
                            eff,
                            amt_cents,
                            fee_owed_now,
                            base_rate_m,
                            &alt_rc,
                            convention,
                            rounding_mode,
                            anchor_day,
                            false,
                            p.principal_only,
                        ) {
                            if cand == rep {
                                let offset = orig_d.days_between(shifted_d);
                                let later = count_later_matches(
                                    idx,
                                    convention,
                                    false,
                                    rounding_mode,
                                    0,
                                    base_rate_m,
                                    &alt_rc,
                                    false,
                                    false,
                                    false,
                                );
                                let replace = match best_rc_date {
                                    None => true,
                                    Some((prev_off, _, _, prev_later)) => {
                                        later > prev_later
                                            || (later == prev_later && offset.abs() < prev_off.abs())
                                    }
                                };
                                if replace {
                                    best_rc_date = Some((offset, shifted_d, orig_d, later));
                                }
                            }
                        }
                    }
                }
                if let Some((offset, shifted_d, orig_d, later)) = best_rc_date {
                    let dir = if offset < 0 { "early" } else { "late" };
                    let abs_d = offset.abs();
                    causes.push(DifferenceCause {
                        code: "RATE_CHANGE_DATE".into(),
                        detail: format!(
                            "Rate change applied {} day{} {} ({} instead of {})",
                            abs_d,
                            if abs_d == 1 { "" } else { "s" },
                            dir,
                            shifted_d,
                            orig_d
                        ),
                        later_payments_explained: later,
                        later_payments,
                    });
                }
            }

            // 3c. WRONG_RATE (#88): algebraically solve implied annual rate from reported interest & check later payments
            if bal > 0 && rep.interest > unpaid_int && rep.fees == exp.fees {
                let implied_int = rep.interest - unpaid_int;
                let (yf_num, yf_den) = if expected_monthly_30_360 {
                    (1i128, 12i128)
                } else if eff > cursor {
                    crate::calendar::year_fraction(cursor, eff, convention)
                } else {
                    (0i128, 1i128)
                };
                if yf_num > 0 && yf_den > 0 {
                    let yf = (yf_num as f64) / (yf_den as f64);
                    let raw_rate_m = ((implied_int as f64) / ((bal as f64) * yf) * 1_000_000.0).round() as i64;
                    let mut rate_probes: Vec<i64> = Vec::new();
                    // Probe clean roundings (0.5%, 0.25%, 0.125%, 0.1%, 0.05%, 0.01%, 0.001%) around raw_rate_m
                    for grain in [5000i64, 2500, 1250, 1000, 500, 100, 10] {
                        let nearest = ((raw_rate_m + grain / 2) / grain) * grain;
                        for delta in [-grain, 0, grain] {
                            let cand_r = nearest + delta;
                            if (0..=10_000_000).contains(&cand_r)
                                && cand_r != base_rate_m
                                && !rate_probes.contains(&cand_r)
                            {
                                rate_probes.push(cand_r);
                            }
                        }
                    }
                    let mut best_wrong_rate: Option<(i64, usize, i64)> = None;
                    for alt_rate_m in rate_probes {
                        if let Ok((cand, _)) = compute_single_step_split(
                            bal,
                            unpaid_int,
                            cursor,
                            eff,
                            amt_cents,
                            fee_owed_now,
                            alt_rate_m,
                            &rate_changes,
                            convention,
                            rounding_mode,
                            anchor_day,
                            expected_monthly_30_360,
                            p.principal_only,
                        ) {
                            if cand == rep {
                                let later = count_later_matches(
                                    idx,
                                    convention,
                                    expected_monthly_30_360,
                                    rounding_mode,
                                    0,
                                    alt_rate_m,
                                    &rate_changes,
                                    false,
                                    false,
                                    false,
                                );
                                // Cleanliness score: prefer 0.5% / 0.25% / 0.01% over jagged 0.001% on ties
                                let cleanliness = if alt_rate_m % 5000 == 0 {
                                    4
                                } else if alt_rate_m % 1000 == 0 {
                                    3
                                } else if alt_rate_m % 100 == 0 {
                                    2
                                } else {
                                    1
                                };
                                let replace = match best_wrong_rate {
                                    None => true,
                                    Some((_, prev_later, prev_clean)) => {
                                        later > prev_later
                                            || (later == prev_later && cleanliness > prev_clean)
                                    }
                                };
                                if replace {
                                    best_wrong_rate = Some((alt_rate_m, later, cleanliness));
                                }
                            }
                        }
                    }
                    if let Some((alt_rate_m, later, _)) = best_wrong_rate {
                        causes.push(DifferenceCause {
                            code: "WRONG_RATE".into(),
                            detail: format!(
                                "Annual rate {:.3}% used instead of {:.3}%",
                                (alt_rate_m as f64) / 10_000.0,
                                (base_rate_m as f64) / 10_000.0
                            ),
                            later_payments_explained: later,
                            later_payments,
                        });
                    }
                }
            }

            // 3d. DUPLICATE_PAYMENT (#88): payment posted twice (either double amount on this step or same amount as prior step reducing balance twice)
            let is_dup_double_amt = compute_single_step_split(
                bal,
                unpaid_int,
                cursor,
                eff,
                amt_cents.saturating_mul(2),
                fee_owed_now,
                base_rate_m,
                &rate_changes,
                convention,
                rounding_mode,
                anchor_day,
                expected_monthly_30_360,
                p.principal_only,
            )
            .is_ok_and(|(cand, _)| cand == rep);
            let is_dup_extra_bal_drop = rep.fees == exp.fees
                && rep.interest == exp.interest
                && rep.principal == exp.principal
                && (exp.balance - rep.balance) == amt_cents
                && amt_cents > 0;
            let is_dup_prev_step = idx > 0
                && steps[idx - 1].2 == amt_cents
                && (exp.balance - rep.balance) == amt_cents;
            let is_dup_two_sequential = {
                // Applying the payment twice on the same date: second posting pays 0 interest and `amt_cents` principal
                let bal_after_first = exp.balance;
                let prin_second = amt_cents.min(bal_after_first);
                let bal_after_second = bal_after_first - prin_second;
                rep.fees == exp.fees
                    && rep.interest == exp.interest
                    && ((rep.principal == exp.principal + prin_second && rep.balance == bal_after_second)
                        || (rep.principal == exp.principal && rep.balance == bal_after_second))
                    && prin_second > 0
            };
            if is_dup_double_amt || is_dup_extra_bal_drop || is_dup_prev_step || is_dup_two_sequential {
                causes.push(DifferenceCause {
                    code: "DUPLICATE_PAYMENT".into(),
                    detail: format!(
                        "Payment {} ({}¢) appears to have been posted twice",
                        p.id, amt_cents
                    ),
                    later_payments_explained: later_payments,
                    later_payments,
                });
            }

            // 3e. INTEREST_CAPITALIZED (#88, #265): prior unpaid interest shortfall added to principal
            if unpaid_int > 0 {
                let cap_bal = bal.saturating_add(unpaid_int);
                let cap_match = compute_single_step_split(
                    cap_bal,
                    0,
                    cursor,
                    eff,
                    amt_cents,
                    fee_owed_now,
                    base_rate_m,
                    &rate_changes,
                    convention,
                    rounding_mode,
                    anchor_day,
                    expected_monthly_30_360,
                    p.principal_only,
                )
                .is_ok_and(|(cand, _)| cand == rep);
                if cap_match || (rep.interest == exp.interest && (rep.balance - exp.balance) == unpaid_int) {
                    causes.push(DifferenceCause {
                        code: "INTEREST_CAPITALIZED".into(),
                        detail: format!(
                            "Prior unpaid interest ({}¢) was capitalized into principal",
                            unpaid_int
                        ),
                        later_payments_explained: later_payments,
                        later_payments,
                    });
                }
            }

            // 4. SPLIT_REVERSED: interest & principal swapped
            if rep.fees == exp.fees
                && rep.interest == exp.principal
                && rep.principal == exp.interest
                && rep.interest != rep.principal
                && rep.balance == (bal - rep.principal).max(0)
            {
                causes.push(DifferenceCause {
                    code: "SPLIT_REVERSED".into(),
                    detail: "Interest and principal amounts are swapped".into(),
                    later_payments_explained: 0,
                    later_payments,
                });
            }

            // 5. FEE_SKIPPED: expected fee owed > 0, reported fees == 0, split matches without fee
            if fee_owed_now > 0 && rep.fees == 0 {
                if let Ok((cand, _)) = compute_single_step_split(
                    bal,
                    unpaid_int,
                    cursor,
                    eff,
                    amt_cents,
                    0,
                    base_rate_m,
                    &rate_changes,
                    convention,
                    rounding_mode,
                    anchor_day,
                    expected_monthly_30_360,
                    p.principal_only,
                ) {
                    if cand == rep {
                        let later = count_later_matches(
                            idx,
                            convention,
                            expected_monthly_30_360,
                            rounding_mode,
                            0,
                            base_rate_m,
                            &rate_changes,
                            true,
                            false,
                            false,
                        );
                        causes.push(DifferenceCause {
                            code: "FEE_SKIPPED".into(),
                            detail: format!(
                                "Same split without collecting {}¢ owed fee",
                                fee_owed_now
                            ),
                            later_payments_explained: later,
                            later_payments,
                        });
                    }
                }
            }

            // 6. ROUNDING_MODE (#88): try ALL other 11 rounding modes (do NOT stop at first match!)
            for &alt_rm in &RoundingMode::ALL {
                if alt_rm == rounding_mode {
                    continue;
                }
                if let Ok((cand, _)) = compute_single_step_split(
                    bal,
                    unpaid_int,
                    cursor,
                    eff,
                    amt_cents,
                    fee_owed_now,
                    base_rate_m,
                    &rate_changes,
                    convention,
                    alt_rm,
                    anchor_day,
                    expected_monthly_30_360,
                    p.principal_only,
                ) {
                    if cand == rep {
                        let later = count_later_matches(
                            idx,
                            convention,
                            expected_monthly_30_360,
                            alt_rm,
                            0,
                            base_rate_m,
                            &rate_changes,
                            false,
                            false,
                            false,
                        );
                        causes.push(DifferenceCause {
                            code: "ROUNDING_MODE".into(),
                            detail: format!("Rounding mode {:?} instead of {:?}", alt_rm, rounding_mode),
                            later_payments_explained: later,
                            later_payments,
                        });
                    }
                }
            }

            // Rule 3 (#38 & #88): Rank matching causes by `later_payments_explained` descending;
            // on ties (e.g. single-payment loans), exact-contract-rate causes outrank solved WRONG_RATE.
            let cause_priority = |code: &str| -> u8 {
                match code {
                    "PRINCIPAL_ONLY_IGNORED" => 0,
                    "DAY_COUNT" => 1,
                    "RATE_CHANGE_MISSED" => 2,
                    "RATE_CHANGE_DATE" => 3,
                    "BOTH_ENDPOINTS_INCLUSIVE" => 4,
                    "ROUNDING_MODE" => 5,
                    "FEE_SKIPPED" => 6,
                    "SPLIT_REVERSED" => 7,
                    "DUPLICATE_PAYMENT" => 8,
                    "INTEREST_CAPITALIZED" => 9,
                    "PAYMENT_DATE" => 10,
                    "WRONG_RATE" => 11,
                    _ => 12,
                }
            };
            causes.sort_by(|a, b| {
                b.later_payments_explained
                    .cmp(&a.later_payments_explained)
                    .then_with(|| cause_priority(&a.code).cmp(&cause_priority(&b.code)))
            });

            differences.push(ExplainedDifference {
                payment_id: p.id.clone(),
                date: eff.to_iso(),
                field: field_name.into(),
                expected_cents: exp_val,
                reported_cents: rep_val,
                delta_cents: rep_val - exp_val,
                supported_side,
                causes,
            });
        }

        // Update fee states based on what was actually reported as paid (Rule 2 continuity)
        let mut rep_f = rep.fees;
        for f in &mut fee_states {
            if rep_f <= 0 {
                break;
            }
            if f.effective_date <= eff && f.waived_date.is_none_or(|w| eff < w) {
                let due = (f.amount_cents - f.paid_cents).max(0);
                let pf = rep_f.min(due);
                f.paid_cents += pf;
                rep_f -= pf;
            }
        }

        // Rule 2: Continue from reported balance so later differences are separated from prior carry-over!
        bal = rep.balance;
        unpaid_int = if differs { 0 } else { next_ui };
        cursor = eff;
    }

    let primary_cause = differences
        .first()
        .and_then(|d| d.causes.first())
        .map(|c| c.code.clone());

    Ok(LoanDifferenceExplanation {
        core_version: format!("twinpencils-core {}", env!("CARGO_PKG_VERSION")),
        loan_id: case.loan.id.clone(),
        as_of: as_of.into(),
        differences,
        ending_balance_delta_cents,
        primary_cause,
    })
}

/// Runs `explain_loan_differences` across a portfolio and groups loans by primary cause
/// with loan counts and total dollar impact (#38 Rule 4).
pub fn explain_portfolio_differences(
    cases: &[LoanCase],
    as_of: &str,
) -> Result<PortfolioExplanationReport, String> {
    let _ = Ymd::parse(as_of).ok_or_else(|| format!("Invalid asOf date: {}", as_of))?;
    let mut loans = Vec::with_capacity(cases.len());
    let mut errors = Vec::new();
    let mut groups: BTreeMap<String, (Vec<String>, i64)> = BTreeMap::new();
    let mut loans_with_differences = 0usize;

    for case in cases {
        match explain_loan_differences(case, as_of) {
            Ok(exp) => {
                if !exp.differences.is_empty() {
                    loans_with_differences += 1;
                    let code = exp
                        .primary_cause
                        .clone()
                        .unwrap_or_else(|| "UNEXPLAINED".into());
                    let impact = exp.ending_balance_delta_cents.abs();
                    let entry = groups.entry(code).or_insert_with(|| (Vec::new(), 0));
                    entry.0.push(exp.loan_id.clone());
                    entry.1 = checked_add_i64(entry.1, impact, "portfolioCauseImpact")?;
                }
                loans.push(exp);
            }
            Err(e) => {
                errors.push(PortfolioLoanError {
                    loan_id: case.loan.id.clone(),
                    error: e,
                });
            }
        }
    }

    let mut cause_groups: Vec<PortfolioCauseGroup> = groups
        .into_iter()
        .map(|(code, (loan_ids, total_impact_cents))| PortfolioCauseGroup {
            code,
            loan_count: loan_ids.len(),
            loan_ids,
            total_impact_cents,
        })
        .collect();
    cause_groups.sort_by(|a, b| {
        b.loan_count
            .cmp(&a.loan_count)
            .then_with(|| b.total_impact_cents.cmp(&a.total_impact_cents))
    });

    Ok(PortfolioExplanationReport {
        core_version: format!("twinpencils-core {}", env!("CARGO_PKG_VERSION")),
        as_of: as_of.into(),
        checked: cases.len(),
        loans_with_differences,
        loans,
        cause_groups,
        errors,
    })
}

// ==================== ISSUE #93 & #103: FULL SERVICING-LOAN VERIFICATION & PER-LOAN JSON ISOLATION ====================

/// One posted payment allocation record supplied alongside `servicingLoan` (#93).
/// Accepts either cent-denominated fields (`feesCents`/`interestCents`/`principalCents`/`balanceCents`)
/// or USD fields (`fees`/`interest`/`principal`/`balance`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingPostedPayment {
    pub deposit_id: String,
    #[serde(default)]
    pub fees_cents: Option<i64>,
    #[serde(default)]
    pub interest_cents: Option<i64>,
    #[serde(default)]
    pub principal_cents: Option<i64>,
    #[serde(default)]
    pub balance_cents: Option<i64>,
    #[serde(default)]
    pub fees: Option<f64>,
    #[serde(default)]
    pub interest: Option<f64>,
    #[serde(default)]
    pub principal: Option<f64>,
    #[serde(default)]
    pub balance: Option<f64>,
}

/// Verification case accepting the full `ServicingLoanInput` directly alongside servicer-posted splits (#93).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingVerifyCase {
    pub servicing_loan: ServicingLoanInput,
    pub posted: Vec<ServicingPostedPayment>,
    #[serde(default)]
    pub tolerance_cents: Option<i64>,
    #[serde(default)]
    pub seed: Option<SeedEvidence>,
}

fn posted_to_cents(
    cents_opt: Option<i64>,
    usd_opt: Option<f64>,
    label: &str,
) -> Result<Option<i64>, String> {
    let from_cents = match cents_opt {
        Some(c) => {
            if c.abs() > crate::MAX_MONETARY_CENTS {
                return Err(format!("{} out of range", label));
            }
            Some(c)
        }
        None => None,
    };
    let from_usd = match usd_opt {
        Some(u) => Some(usd_to_cents(u, label)?),
        None => None,
    };
    // Reject disagreeing cent/dollar aliases fail-closed (#255).
    match (from_cents, from_usd) {
        (Some(c), Some(u)) if c != u => Err(format!(
            "{} has conflicting cent ({}¢) and dollar ({}¢) values",
            label, c, u
        )),
        (Some(c), _) => Ok(Some(c)),
        (None, Some(u)) => Ok(Some(u)),
        (None, None) => Ok(None),
    }
}

/// Verify any loan accepted by `evaluate_servicing_loan` (including weekly/biweekly/semi-monthly,
/// IO, balloons, rate floors/caps, changes, adjustments, opening handoffs, etc.) against servicer-posted splits (#93).
pub fn verify_servicing_loan_case(
    case: &ServicingVerifyCase,
    as_of: &str,
) -> Result<VerifiedLoan, String> {
    let _ = Ymd::parse(as_of).ok_or_else(|| format!("Invalid asOf date: {}", as_of))?;
    let tol_c = case.tolerance_cents.unwrap_or(0);
    if !(0..=crate::MAX_MONETARY_CENTS).contains(&tol_c) {
        return Err(format!("{} toleranceCents out of range", case.servicing_loan.id));
    }
    let mut loan_in = case.servicing_loan.clone();
    // `include` is a response-shaping filter, never a loan rule (#251).
    loan_in.include = None;
    loan_in.certify = false;
    if !as_of.trim().is_empty() {
        loan_in.snapshot_date = as_of.to_string();
    }
    let rep = evaluate_servicing_loan(&loan_in)?;

    let mut posted_map: HashMap<&str, &ServicingPostedPayment> = HashMap::new();
    for p in &case.posted {
        if posted_map.insert(p.deposit_id.as_str(), p).is_some() {
            return Err(format!(
                "{} has duplicate posted depositId {}",
                loan_in.id, p.deposit_id
            ));
        }
    }

    let applied_traces: Vec<&crate::servicing::DepositAllocationTrace> = rep
        .deposit_traces
        .iter()
        .filter(|t| t.active && t.applied_as_of_snapshot)
        .collect();
    if posted_map.len() != applied_traces.len()
        || applied_traces
            .iter()
            .any(|t| !posted_map.contains_key(t.deposit_id.as_str()))
    {
        return Err(format!(
            "{} needs one posted record per applied deposit ({} expected, {} supplied)",
            loan_in.id,
            applied_traces.len(),
            posted_map.len()
        ));
    }

    let mut rows = Vec::with_capacity(applied_traces.len());
    let mut loan_payments = Vec::with_capacity(applied_traces.len());
    for t in &applied_traces {
        let actual = posted_map[t.deposit_id.as_str()];
        let rep_f = posted_to_cents(
            actual.fees_cents,
            actual.fees,
            &format!("{} deposit {} posted.fees", loan_in.id, t.deposit_id),
        )?
        .unwrap_or(0);
        let rep_i = posted_to_cents(
            actual.interest_cents,
            actual.interest,
            &format!("{} deposit {} posted.interest", loan_in.id, t.deposit_id),
        )?
        .unwrap_or(0);
        let rep_p = posted_to_cents(
            actual.principal_cents,
            actual.principal,
            &format!("{} deposit {} posted.principal", loan_in.id, t.deposit_id),
        )?
        .unwrap_or(0);
        let rep_b = posted_to_cents(
            actual.balance_cents,
            actual.balance,
            &format!("{} deposit {} posted.balance", loan_in.id, t.deposit_id),
        )?
        .unwrap_or(t.loan_principal_after_cents);

        let pairs = [
            ("interest", t.allocated_interest_cents, rep_i),
            ("fees", t.allocated_fees_cents, rep_f),
            ("principal", t.allocated_principal_cents, rep_p),
            ("balance", t.loan_principal_after_cents, rep_b),
        ];
        let mut comparisons = Vec::with_capacity(4);
        let mut changes = Vec::new();
        for (field, exp_c, rep_c) in pairs {
            let delta_c = checked_sub_i64(rep_c, exp_c, "servicingVerifyDelta")?;
            let comp = FieldComparison {
                field: field.into(),
                expected: cents_to_usd(exp_c),
                reported: cents_to_usd(rep_c),
                delta: cents_to_usd(delta_c),
            };
            if delta_c.abs() > tol_c {
                changes.push(comp.clone());
            }
            comparisons.push(comp);
        }
        loan_payments.push(LoanPayment {
            id: t.deposit_id.clone(),
            date: t.effective_date.clone(),
            amount: cents_to_usd(t.gross_amount_cents),
            principal_only: false,
        });
        rows.push(VerifiedRow {
            id: t.deposit_id.clone(),
            date: t.effective_date.clone(),
            amount: cents_to_usd(t.gross_amount_cents),
            comparisons,
            changes,
        });
    }

    let first_difference = rows.iter().find(|r| !r.changes.is_empty()).cloned();
    let ending_balance = if let Some(last_row) = rows.last() {
        last_row
            .comparisons
            .iter()
            .find(|c| c.field == "balance")
            .unwrap()
            .clone()
    } else {
        let rem = cents_to_usd(rep.summary.remaining_principal_cents);
        FieldComparison {
            field: "balance".into(),
            expected: rem,
            reported: rem,
            delta: 0.0,
        }
    };

    let rate_pct = loan_in
        .annual_rate_pct
        .unwrap_or((loan_in.annual_rate_bps as f64) / 100.0);
    let summary_loan = Loan {
        id: loan_in.id.clone(),
        loan_amount: cents_to_usd(loan_in.principal_cents),
        annual_interest_rate: rate_pct / 100.0,
        annual_rate_pct: Some(rate_pct),
        term: loan_in.term_months,
        start_date: loan_in.start_date.clone(),
        payments: loan_payments,
        billing_model: Some(loan_in.billing_model),
        convention: Some(loan_in.convention),
        rounding_mode: Some(loan_in.rounding_mode),
        contract_payment_cents: loan_in.contract_payment_cents,
        tolerance_cents: case.tolerance_cents,
        due_day: loan_in.due_day,
        first_due_date: loan_in.first_due_date.clone(),
        due_dates: Vec::new(),
        due_date_overrides: loan_in.due_date_overrides.clone(),
        interest_rounding_rule: Some(loan_in.interest_rounding_rule),
        rate_changes: Vec::new(),
        fees: loan_in.fees.clone(),
        early_payment_window_days: loan_in.early_payment_window_days,
        regular_payments_count_from: Some(loan_in.regular_payments_count_from),
    };

    Ok(VerifiedLoan {
        core_version: format!("twinpencils-core {}", env!("CARGO_PKG_VERSION")),
        loan: summary_loan,
        rows,
        first_difference,
        seed: case.seed.clone(),
        ending_balance_delta: ending_balance.delta,
        ending_balance,
    })
}

/// Explain payment-level differences on a full `ServicingVerifyCase` (#93).
pub fn explain_servicing_loan_differences(
    case: &ServicingVerifyCase,
    as_of: &str,
) -> Result<LoanDifferenceExplanation, String> {
    let verified = verify_servicing_loan_case(case, as_of)?;
    let mut differences: Vec<ExplainedDifference> = Vec::new();
    let total_rows = verified.rows.len();
    for (idx, row) in verified.rows.iter().enumerate() {
        if row.changes.is_empty() {
            continue;
        }
        let primary = row
            .changes
            .iter()
            .find(|c| c.field == "fees")
            .or_else(|| row.changes.iter().find(|c| c.field == "interest"))
            .or_else(|| row.changes.iter().find(|c| c.field == "principal"))
            .unwrap_or(&row.changes[0]);
        let exp_c = usd_to_cents(primary.expected, "expected")?;
        let rep_c = usd_to_cents(primary.reported, "reported")?;
        let mut causes = Vec::new();

        // Probe alternative day counts and rounding modes on the full servicing engine!
        let later = total_rows.saturating_sub(idx + 1);
        for &alt_conv in &DayCountConvention::ALL {
            if alt_conv == case.servicing_loan.convention {
                continue;
            }
            let mut probe = case.clone();
            probe.servicing_loan.convention = alt_conv;
            if let Ok(pv) = verify_servicing_loan_case(&probe, as_of) {
                if pv.rows.get(idx).is_some_and(|r| r.changes.is_empty()) {
                    let later_ok = pv.rows.iter().skip(idx + 1).filter(|r| r.changes.is_empty()).count();
                    causes.push(DifferenceCause {
                        code: "DAY_COUNT".into(),
                        detail: format!(
                            "Day count {:?} instead of {:?}",
                            alt_conv, case.servicing_loan.convention
                        ),
                        later_payments_explained: later_ok,
                        later_payments: later,
                    });
                }
            }
        }
        for &alt_rm in &RoundingMode::ALL {
            if alt_rm == case.servicing_loan.rounding_mode {
                continue;
            }
            let mut probe = case.clone();
            probe.servicing_loan.rounding_mode = alt_rm;
            if let Ok(pv) = verify_servicing_loan_case(&probe, as_of) {
                if pv.rows.get(idx).is_some_and(|r| r.changes.is_empty()) {
                    let later_ok = pv.rows.iter().skip(idx + 1).filter(|r| r.changes.is_empty()).count();
                    causes.push(DifferenceCause {
                        code: "ROUNDING_MODE".into(),
                        detail: format!(
                            "Rounding mode {:?} instead of {:?}",
                            alt_rm, case.servicing_loan.rounding_mode
                        ),
                        later_payments_explained: later_ok,
                        later_payments: later,
                    });
                }
            }
        }
        causes.sort_by_key(|a| std::cmp::Reverse(a.later_payments_explained));
        differences.push(ExplainedDifference {
            payment_id: row.id.clone(),
            date: row.date.clone(),
            field: primary.field.clone(),
            expected_cents: exp_c,
            reported_cents: rep_c,
            delta_cents: rep_c - exp_c,
            supported_side: "EXPECTED_CONTRACT".into(),
            causes,
        });
    }
    let primary_cause = differences
        .first()
        .and_then(|d| d.causes.first())
        .map(|c| c.code.clone());
    let end_delta_c = usd_to_cents_safe(verified.ending_balance_delta, "endingBalanceDelta")?;
    Ok(LoanDifferenceExplanation {
        core_version: format!("twinpencils-core {}", env!("CARGO_PKG_VERSION")),
        loan_id: case.servicing_loan.id.clone(),
        as_of: as_of.into(),
        differences,
        ending_balance_delta_cents: end_delta_c,
        primary_cause,
    })
}

fn extract_case_loan_id(val: &serde_json::Value, idx: usize) -> String {
    val.get("servicingLoan")
        .and_then(|l| l.get("id"))
        .and_then(|v| v.as_str())
        .or_else(|| val.get("loan").and_then(|l| l.get("id")).and_then(|v| v.as_str()))
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("cases[{}]", idx))
}

/// Verify a single JSON loan case supporting BOTH `{ loan, reported }` and `{ servicingLoan, posted }` (#93, #103).
pub fn verify_loan_value(val: &serde_json::Value, as_of: &str) -> Result<VerifiedLoan, String> {
    if val.get("servicingLoan").is_some() {
        let sc: ServicingVerifyCase = diagnose_json_value_error(val, "Invalid verifyLoan servicingLoan case")?;
        verify_servicing_loan_case(&sc, as_of)
    } else {
        let lc: LoanCase = diagnose_json_value_error(val, "Invalid verifyLoan case")?;
        verify_loan(&lc, as_of)
    }
}

/// Verify a portfolio of raw JSON loan cases (supporting both legacy and `servicingLoan` cases)
/// without aborting when one case has malformed/missing/wrong-type fields (#93, #103).
pub fn verify_portfolio_values(
    values: &[serde_json::Value],
    as_of: &str,
) -> Result<PortfolioReport, String> {
    let _ = Ymd::parse(as_of).ok_or_else(|| format!("Invalid asOf date: {}", as_of))?;
    let mut seen: HashSet<String> = HashSet::new();
    let mut results = Vec::with_capacity(values.len());
    let mut errors = Vec::new();
    let mut flagged = 0usize;
    let mut matched = 0usize;
    let mut affected_c = 0i64;
    let mut largest_diff_c = 0i64;

    for (idx, val) in values.iter().enumerate() {
        let lid = extract_case_loan_id(val, idx);
        if !seen.insert(lid.clone()) {
            errors.push(PortfolioLoanError {
                loan_id: lid.clone(),
                error: format!("{} (index {}): Duplicate loan ID", lid, idx),
            });
            continue;
        }
        match verify_loan_value(val, as_of) {
            Ok(verified) => {
                if verified.first_difference.is_some() {
                    flagged += 1;
                } else {
                    matched += 1;
                }
                let delta_c = usd_to_cents_safe(verified.ending_balance_delta, "endingBalanceDelta")?
                    .checked_abs()
                    .ok_or_else(|| "portfolio.affected overflowed i64".to_string())?;
                if delta_c > largest_diff_c {
                    largest_diff_c = delta_c;
                }
                affected_c = checked_add_i64(affected_c, delta_c, "portfolio.affected")?;
                results.push(verified);
            }
            Err(err) => {
                errors.push(PortfolioLoanError {
                    loan_id: lid.clone(),
                    error: format!("{} (index {}): {}", lid, idx, err),
                });
            }
        }
    }
    let totals = try_dashboard_totals(&results)?;
    Ok(PortfolioReport {
        core_version: format!("twinpencils-core {}", env!("CARGO_PKG_VERSION")),
        as_of: as_of.into(),
        checked: values.len(),
        matched,
        largest_difference: cents_to_usd(largest_diff_c),
        results,
        errors,
        flagged,
        affected: cents_to_usd(affected_c),
        totals,
    })
}

/// Explain differences on a single JSON case supporting BOTH `{ loan, reported }` and `{ servicingLoan, posted }` (#88, #93, #103).
pub fn explain_loan_differences_value(
    val: &serde_json::Value,
    as_of: &str,
) -> Result<LoanDifferenceExplanation, String> {
    if val.get("servicingLoan").is_some() {
        let sc: ServicingVerifyCase =
            diagnose_json_value_error(val, "Invalid explainLoanDifferences servicingLoan case")?;
        explain_servicing_loan_differences(&sc, as_of)
    } else {
        let lc: LoanCase = diagnose_json_value_error(val, "Invalid explainLoanDifferences case")?;
        explain_loan_differences(&lc, as_of)
    }
}

/// Explain differences across a portfolio of raw JSON cases without aborting on malformed records (#88, #93, #103).
pub fn explain_portfolio_differences_values(
    values: &[serde_json::Value],
    as_of: &str,
) -> Result<PortfolioExplanationReport, String> {
    let _ = Ymd::parse(as_of).ok_or_else(|| format!("Invalid asOf date: {}", as_of))?;
    let mut loans = Vec::with_capacity(values.len());
    let mut errors = Vec::new();
    let mut groups: BTreeMap<String, (Vec<String>, i64)> = BTreeMap::new();
    let mut loans_with_differences = 0usize;

    for (idx, val) in values.iter().enumerate() {
        let lid = extract_case_loan_id(val, idx);
        match explain_loan_differences_value(val, as_of) {
            Ok(exp) => {
                if !exp.differences.is_empty() {
                    loans_with_differences += 1;
                    let code = exp
                        .primary_cause
                        .clone()
                        .unwrap_or_else(|| "UNEXPLAINED".into());
                    let impact = exp.ending_balance_delta_cents.abs();
                    let entry = groups.entry(code).or_insert_with(|| (Vec::new(), 0));
                    entry.0.push(exp.loan_id.clone());
                    entry.1 = checked_add_i64(entry.1, impact, "portfolioCauseImpact")?;
                }
                loans.push(exp);
            }
            Err(e) => {
                errors.push(PortfolioLoanError {
                    loan_id: lid.clone(),
                    error: format!("{} (index {}): {}", lid, idx, e),
                });
            }
        }
    }

    let mut cause_groups: Vec<PortfolioCauseGroup> = groups
        .into_iter()
        .map(|(code, (loan_ids, total_impact_cents))| PortfolioCauseGroup {
            code,
            loan_count: loan_ids.len(),
            loan_ids,
            total_impact_cents,
        })
        .collect();
    cause_groups.sort_by(|a, b| {
        b.loan_count
            .cmp(&a.loan_count)
            .then_with(|| b.total_impact_cents.cmp(&a.total_impact_cents))
    });

    Ok(PortfolioExplanationReport {
        core_version: format!("twinpencils-core {}", env!("CARGO_PKG_VERSION")),
        as_of: as_of.into(),
        checked: values.len(),
        loans_with_differences,
        loans,
        cause_groups,
        errors,
    })
}
