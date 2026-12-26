//! Runtime Invariant Certification (`proof-certificate.v1`) and Offline Kani Harnesses.
//!
//! Scope & Honesty Note (#28):
//! - `certify_servicing_loan` executes **runtime self-consistency & conservation checks** directly
//!   on the evaluated `crates/twinpencils-core` output (including independent payoff/accrual
//!   reconciliation and cross-verification against `replay_dsi_loan`). It proves that the library's
//!   accounting outputs are internally self-consistent and satisfy conservation laws; it does NOT
//!   independently certify external legal/contractual compliance, and does NOT run Kani or Verus
//!   SMT solvers at runtime.
//! - `#[cfg(kani)]` harnesses below are bounded model-checking proofs intended for manual offline
//!   execution via `cargo kani -p twinpencils-core` (not run in GitHub Actions CI).
//! - `proofs/verus/loan_invariants.rs` contains standalone Z3-backed reference specifications
//!   modeling isolated waterfall and rounding formulas (not compiled against this crate and not run in CI).

use crate::calendar::{
    days_30u_360_anchored, days_across_anchors, days_between_convention, encode_us30_anchor,
    moved_period_takes_new_due_day, resolve_rate_millionths, us30_period_clamps_31st,
    us30_rest_clamps_31st, year_fraction, year_fraction_icma, DayCountConvention,
};
use crate::date::Ymd;
use crate::dsi::{
    accrue_across_rates_and_anchors, accrue_across_rates_and_anchors_with_carry,
    accrue_within_billing_period, replay_dsi_loan, DsiExactCarry, DsiInput,
    DsiInterestRoundingRule, DsiRateSegment, DsiReceipt, WithinBillingPeriodAccrual,
};
use crate::fixed_monthly::try_build_fixed_monthly_schedule;
use crate::rounding::{round_rational, RoundingMode};
use crate::servicing::{
    build_effective_rate_timeline, evaluate_servicing_loan, AllocationStrategy, BillingModel,
    EarlyInstallmentRule, ModifyUnpaidInterestRule, PartialMonthMode, PaymentFrequency,
    ServicingChange, ServicingEvaluationReport, ServicingLoanInput, SkipInterestRule,
};
use crate::{checked_add_i64, MAX_MONETARY_CENTS};
use serde::{Deserialize, Serialize};

pub const PROOF_CERTIFICATE_VERSION: &str = "proof-certificate.v1";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FormalInvariantCheck {
    pub id: String,
    pub law: String,
    pub passed: bool,
    pub verifier: String,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProofEngineCapability {
    pub engine: String,
    pub tier: String,
    pub status: String,
    pub target: String,
    pub notes: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProofCertificateV1 {
    pub version: String,
    pub loan_id: String,
    pub snapshot_date: String,
    /// `"CERTIFIED"` (self-consistent across all runtime conservation checks) or `"INVARIANT_FAILED"`.
    pub status: String,
    /// Explicit self-consistency indicator (`#28`): clarifies that runtime checks verify internal
    /// accounting/mathematical consistency rather than external contract compliance.
    #[serde(default)]
    pub consistency_scope: String,
    /// True iff all runtime invariant checks in `invariants` passed for this evaluation.
    /// Note: reflects runtime self-consistency verification on this loan, not an automated CI-run Kani/Verus proof.
    pub all_invariants_proved: bool,
    /// Number of non-fatal input warnings emitted by `evaluateServicingLoan` (#102).
    #[serde(default)]
    pub warning_count: usize,
    /// Independent verification checks skipped for this loan (empty when all ran) (#117).
    #[serde(default)]
    pub skipped_checks: Vec<String>,
    pub core_version: String,
    pub invariants: Vec<FormalInvariantCheck>,
    pub engines: Vec<ProofEngineCapability>,
}

/// The two due days a twice-a-month loan starts with: `dueDays`, or the pair that follows from its first due date or start date.
fn first_due_days(input: &ServicingLoanInput) -> [u8; 2] {
    let start = Ymd::parse(&input.start_date).map_or(1, |d| d.day);
    if let Some(op) = &input.opening {
        let next_due = Ymd::parse(&op.next_due_date);
        let day = op.due_day.or(input.due_day).or(next_due.map(|d| d.day)).unwrap_or(start);
        let day = next_due.map_or(day, |d| day.max(d.day));
        return op.due_days.or(input.due_days).unwrap_or_else(|| PaymentFrequency::default_semi_monthly_pair(day));
    }
    input.due_days.unwrap_or_else(|| {
        let first_due = input.first_due_date.as_deref().and_then(Ymd::parse);
        PaymentFrequency::default_semi_monthly_pair(first_due.map_or(start, |d| d.day))
    })
}

/// The due day every bill's period counts from, and the loan's own due day after the last bill.
/// A `DUE_DATE` change updates the loan's own due day permanently; a one-off `dueDateOverrides`
/// entry moves only that bill (and counts the next bill from the override day only if consecutive).
/// Under 30/360 a twice-a-month loan counts month ends by the later of its two due days (#201, #210).
fn period_due_days(
    input: &ServicingLoanInput,
    dues: &[Ymd],
    onboarding: usize,
    first: u8,
    own: u8,
    moved: &std::collections::HashMap<Ymd, u8>,
) -> (Vec<u8>, u8) {
    let overridden: std::collections::HashSet<Ymd> = input
        .due_date_overrides
        .iter()
        .filter_map(|o| Ymd::parse(&o.due_date))
        .collect();
    let mut pair = first_due_days(input);
    let month_end = |day: u8, pair: [u8; 2]| input.payment_frequency.month_end_due_day(input.convention, day, pair);
    let (first, mut own) = (month_end(first, pair), month_end(own, pair));
    let mut cur = first;
    let mut days = Vec::with_capacity(dues.len());
    for (k, &due) in dues.iter().enumerate() {
        if k < onboarding {
            days.push(due.day);
        } else if let Some(&day) = moved.get(&due) {
            pair = PaymentFrequency::default_semi_monthly_pair(day);
            own = month_end(day, pair);
            // A due date moved to the end of February ends this period on the same day number the next one starts from (#201, #210, #215).
            days.push(if moved_period_takes_new_due_day(input.convention, due) { own } else { cur });
            cur = own;
        } else if overridden.contains(&due) {
            days.push(cur);
            cur = month_end(due.day, pair);
        } else {
            days.push(if k == onboarding { first } else { own });
            cur = own;
        }
    }
    (days, own)
}

/// Certify all runtime mathematical invariants on a `ServicingLoanInput` directly via the canonical Rust core.
pub fn certify_servicing_loan(input: &ServicingLoanInput) -> Result<ProofCertificateV1, String> {
    let report = evaluate_servicing_loan(input)?;
    verify_servicing_report_invariants(input, &report)
}

/// Independently verify all runtime mathematical invariants against a `ServicingLoanInput` and
/// `ServicingEvaluationReport`. Fails closed (`INVARIANT_FAILED`) if any accounting, payoff,
/// accrual, schedule, rounding, or calendar invariant is violated.
pub fn verify_servicing_report_invariants(
    input: &ServicingLoanInput,
    report: &ServicingEvaluationReport,
) -> Result<ProofCertificateV1, String> {
    let merged_input = crate::servicing::with_pending_changes(input);
    let input: &ServicingLoanInput = &merged_input;
    let mut invariants = Vec::new();
    let mut skipped_checks: Vec<String> = Vec::new();
    let s = &report.summary;

    // 1. Bill-level conservation & non-negative / non-wrapped monetary invariant:
    let mut bill_conservation_ok = true;
    let mut bill_fail_detail = String::new();
    if s.regular_payment_cents < 0
        || s.remaining_principal_cents < 0
        || s.total_scheduled_interest_cents < 0
        || s.total_scheduled_fees_cents < 0
        || s.total_paid_cents < 0
        || s.total_paid_principal_cents < 0
        || s.total_paid_interest_cents
            < -s.unused_interest_credit_cents.saturating_add(s.unearned_interest_paid_cents)
        || s.total_paid_fees_cents < 0
        || s.total_past_due_cents < 0
        || s.unpaid_fees_cents < 0
        || s.total_refunded_cents < 0
        || s.unallocated_overpayment_cents < 0
        || s.payoff_quote_cents < 0
        || s.accrued_interest_to_snapshot_cents < 0
        || s.per_diem_micro_cents < 0
        || s.total_forgiven_cents < 0
        || s.written_off_small_balance_cents < 0
        || s.unused_interest_credit_cents < 0
        || s.held_early_payments_cents < 0
        || s.current_payment_cents < 0
        || s.unearned_interest_paid_cents < 0
        || s.set_aside_cents < 0
    {
        bill_conservation_ok = false;
        bill_fail_detail = "Detected negative/wrapped monetary field in servicing summary.".into();
    }
    // Issue #67 & #76: Past due can NEVER exceed what the borrower owes to pay off the entire loan!
    if bill_conservation_ok && s.total_past_due_cents > s.payoff_quote_cents {
        bill_conservation_ok = false;
        bill_fail_detail = format!(
            "totalPastDueCents ({}¢) exceeds payoffQuoteCents ({}¢).",
            s.total_past_due_cents, s.payoff_quote_cents
        );
    }
    let has_re_age = input
        .changes
        .iter()
        .any(|c| matches!(c, ServicingChange::ReAge { .. }));
    let mut total_slice_gap = 0i64;
    let mut sum_bill_paid_fees = 0i64;
    let mut sum_bill_late_fee_credit = 0i64;
    for b in &report.bills {
        sum_bill_paid_fees = sum_bill_paid_fees.saturating_add(b.paid_fees_cents);
        sum_bill_late_fee_credit = sum_bill_late_fee_credit.saturating_add(b.late_fee_credit_cents);
        if !bill_conservation_ok {
            break;
        }
        if b.opening_balance_cents < 0
            || b.scheduled_interest_cents < 0
            || b.scheduled_fees_cents < 0
            || b.scheduled_principal_cents < 0
            || b.total_due_cents < 0
            || b.paid_fees_cents < 0
            || b.paid_interest_cents < 0
            || b.paid_principal_cents < 0
            || b.total_paid_cents < 0
            || b.late_fee_credit_cents < 0
            || b.late_fee_credit_cents > b.total_paid_cents
            || b.remaining_due_cents < 0
            || b.closing_balance_cents < 0
        {
            bill_conservation_ok = false;
            bill_fail_detail = format!("Bill #{} contains a negative/wrapped monetary amount", b.bill_no);
            break;
        }
        let sum_paid = b
            .paid_fees_cents
            .checked_add(b.paid_interest_cents)
            .and_then(|v| v.checked_add(b.paid_principal_cents));
        let sum_due = b.total_paid_cents.checked_add(b.remaining_due_cents);
        let max_with_fees = b.total_due_cents.checked_add(b.scheduled_fees_cents);
        let due_ok = if report.highlights.is_paid_in_full {
            b.remaining_due_cents == 0
                && b.days_past_due == 0
                && b.status == "PAID"
                && max_with_fees.is_some_and(|m| b.total_paid_cents <= m)
        } else if has_re_age && b.remaining_due_cents == 0 && b.status == "PAID" {
            max_with_fees.is_some_and(|m| b.total_paid_cents <= m)
        } else if !input.fees_count_toward_delinquency
            && b.paid_fees_cents > 0
            && max_with_fees.is_some_and(|m| b.total_paid_cents <= m)
            && (b.remaining_due_cents == 0
                || sum_due == Some(b.total_due_cents)
                || b.paid_interest_cents
                    .checked_add(b.paid_principal_cents)
                    .and_then(|v| v.checked_add(b.remaining_due_cents))
                    == Some(b.total_due_cents))
        {
            true
        } else {
            sum_due == Some(b.total_due_cents)
        };
        if sum_paid != Some(b.total_paid_cents) || !due_ok {
            bill_conservation_ok = false;
            bill_fail_detail = format!(
                "Bill #{} mismatch: paid split {:?} != {} or paid+rem {:?} != {} (paidInFull={})",
                b.bill_no,
                sum_paid,
                b.total_paid_cents,
                sum_due,
                b.total_due_cents,
                report.highlights.is_paid_in_full
            );
            break;
        }
        // #145 Small #20 & #127: Per-bill payment-slice totals must never exceed bill paid_* totals,
        // `sl_f` must exactly equal `b.paid_fees_cents`, and any slice gap (`total_paid_cents - sl_t`)
        // must be explained solely by dated-fee credits (`credit_dated_fee_gaps`, #48/#66).
        if !b.payments.is_empty() {
            let sl_f: i64 = b.payments.iter().map(|p| p.allocated_fees_cents).sum();
            let sl_i: i64 = b.payments.iter().map(|p| p.allocated_interest_cents).sum();
            let sl_p: i64 = b.payments.iter().map(|p| p.allocated_principal_cents).sum();
            let sl_t: i64 = b.payments.iter().map(|p| p.total_cents).sum();
            if sl_f != b.paid_fees_cents
                || sl_i > b.paid_interest_cents
                || sl_p > b.paid_principal_cents
                || sl_t > b.total_paid_cents
            {
                bill_conservation_ok = false;
                bill_fail_detail = format!(
                    "Bill #{} payment-slice mismatch: slices(f={}, i={}, p={}, t={}) != bill(f={}, i={}, p={}, t={}).",
                    b.bill_no, sl_f, sl_i, sl_p, sl_t,
                    b.paid_fees_cents, b.paid_interest_cents, b.paid_principal_cents, b.total_paid_cents
                );
                break;
            }
            total_slice_gap = total_slice_gap.saturating_add(b.total_paid_cents.saturating_sub(sl_t));
        } else if b.total_paid_cents > 0 {
            total_slice_gap = total_slice_gap.saturating_add(b.total_paid_cents);
        }
        // Issue #47: No bill perTermFees fee may be collected before its bill opens (`open_date`)
        if let Some(open_ymd) = Ymd::parse(&b.open_date) {
            for p in &b.payments {
                if p.allocated_fees_cents > 0 {
                    if let Some(eff_ymd) = Ymd::parse(&p.effective_date) {
                        let early_fee_violation = if input.billing_model != BillingModel::Amortized {
                            eff_ymd < open_ymd
                        } else {
                            // In Amortized, a borrower may voluntarily pay their next upcoming bill early,
                            // but a future bill's fee may NEVER be raided while an earlier bill is still unpaid.
                            eff_ymd < open_ymd
                                && report.bills.iter().any(|prev| {
                                    prev.bill_no < b.bill_no && prev.remaining_due_cents > 0
                                })
                        };
                        if early_fee_violation {
                            bill_conservation_ok = false;
                            bill_fail_detail = format!(
                                "Bill #{} fee ({}¢) collected on {} before bill openDate {}.",
                                b.bill_no, p.allocated_fees_cents, p.effective_date, b.open_date
                            );
                            break;
                        }
                    }
                }
            }
        }
    }
    if bill_conservation_ok && sum_bill_late_fee_credit != s.late_fee_credit_cents {
        bill_conservation_ok = false;
        bill_fail_detail = format!(
            "Sum of bill lateFeeCreditCents ({}¢) disagrees with summary lateFeeCreditCents ({}¢).",
            sum_bill_late_fee_credit, s.late_fee_credit_cents
        );
    }
    // #161: Verify delinquencyThresholdCents & highlights DPD consistency on open loans.
    if bill_conservation_ok && !report.highlights.is_paid_in_full && !report.bills.is_empty() {
        let is_all_due_amort = input.billing_model == BillingModel::Amortized
            && input.waterfall_scope == Some(crate::servicing::WaterfallScope::AllDueBills);
        if !is_all_due_amort {
            for b in &report.bills {
                if b.remaining_due_cents <= input.delinquency_threshold_cents
                    && (b.days_past_due != 0 || b.status == "PAST_DUE")
                {
                    bill_conservation_ok = false;
                    bill_fail_detail = format!(
                        "Bill #{} remainingDueCents ({}¢) <= delinquencyThresholdCents ({}¢) must have daysPastDue=0 and status!=PAST_DUE (got dpd={}, status={}).",
                        b.bill_no, b.remaining_due_cents, input.delinquency_threshold_cents, b.days_past_due, b.status
                    );
                    break;
                }
            }
        }
        if bill_conservation_ok {
            let max_bill_dpd = report.bills.iter().map(|b| b.days_past_due).max().unwrap_or(0);
            if report.highlights.days_past_due != max_bill_dpd
                || report.highlights.is_past_due != (max_bill_dpd > 0)
            {
                bill_conservation_ok = false;
                bill_fail_detail = format!(
                    "Highlights DPD mismatch: highlights(isPastDue={}, daysPastDue={}) != max bill daysPastDue ({}).",
                    report.highlights.is_past_due, report.highlights.days_past_due, max_bill_dpd
                );
            } else if max_bill_dpd == 0 && s.total_past_due_cents != 0 {
                bill_conservation_ok = false;
                bill_fail_detail = format!(
                    "totalPastDueCents ({}¢) must be 0 when no bill has daysPastDue > 0.",
                    s.total_past_due_cents
                );
            }
        }
    }
    // #163 Check 1a & #167 Check 1b: Clean FIFO open-loan past-due bounds.
    if bill_conservation_ok
        && !report.highlights.is_paid_in_full
        && input.allocation_strategy == AllocationStrategy::Fifo
        && input.opening.is_none()
        && input.interest_only_periods == 0
        && !input.convert_excess_to_principal
        && !input.fees_count_toward_delinquency
        && s.total_forgiven_cents == 0
        && input
            .deposits
            .iter()
            .filter(|d| d.active && !d.is_adhoc_refund)
            .all(|d| d.apply_to.is_empty() && d.excess_to.is_none())
        && report
            .deposit_traces
            .iter()
            .all(|t| t.held_until_due_date.is_none())
        && !input.changes.iter().any(|c| {
            matches!(
                c,
                ServicingChange::Skip { .. }
                    | ServicingChange::DueDate { .. }
                    | ServicingChange::ReAge { .. }
                    | ServicingChange::Modify { .. }
                    | ServicingChange::Forgive { .. }
                    | ServicingChange::Cancel { .. }
            )
        })
    {
        if let Some(snap_d) = Ymd::parse(&input.snapshot_date) {
            let due_before_snap: i64 = report
                .bills
                .iter()
                .filter(|b| Ymd::parse(&b.due_date).is_some_and(|d| d < snap_d))
                .map(|b| b.total_due_cents)
                .fold(0i64, i64::saturating_add);
            // Check 1a (FIFO Bill-Ordering / #163 — all 3 models, including reopens & past maturity):
            // Cash sitting on later bills cannot leave an earlier due bill past due.
            let paid_toward_due_all: i64 = report
                .bills
                .iter()
                .map(|b| {
                    if b.paid_fees_cents > 0 {
                        b.total_due_cents.saturating_sub(b.remaining_due_cents).max(0)
                    } else {
                        b.total_paid_cents
                    }
                })
                .fold(0i64, i64::saturating_add);
            let max_past_due_fifo = due_before_snap.saturating_sub(paid_toward_due_all).max(0);
            if s.total_past_due_cents > max_past_due_fifo {
                bill_conservation_ok = false;
                bill_fail_detail = format!(
                    "Past due ({}¢) exceeds bills due before snapshot ({}¢) - bill cash paid ({}¢) = {}¢.",
                    s.total_past_due_cents,
                    due_before_snap,
                    paid_toward_due_all,
                    max_past_due_fifo
                );
            }
            // Check 1b (AMORTIZED Added-Interest Bill-Gap Credit / #167):
            let has_pos_int_adj = report
                .interest_adjustments
                .iter()
                .any(|a| a.applied_as_of_snapshot && a.amount_cents > 0);
            let not_past_maturity = report
                .bills
                .last()
                .and_then(|b| Ymd::parse(&b.due_date))
                .is_some_and(|ld| ld >= snap_d);
            let no_unbilled_prin = report
                .deposit_traces
                .iter()
                .filter(|t| t.active && t.applied_as_of_snapshot)
                .all(|t| {
                    let on_bills: i64 = t
                        .bill_allocations
                        .iter()
                        .map(|a| a.allocated_principal_cents)
                        .fold(0i64, i64::saturating_add);
                    t.allocated_principal_cents == on_bills
                });
            if bill_conservation_ok
                && input.billing_model == BillingModel::Amortized
                && input.balance_modifications.is_empty()
                && s.total_refunded_cents == 0
                && not_past_maturity
                && has_pos_int_adj
                && no_unbilled_prin
            {
                let total_paid_dated_fees = s
                    .total_paid_fees_cents
                    .saturating_sub(sum_bill_paid_fees)
                    .max(0);
                let uncredited_dated_fees = total_paid_dated_fees
                    .saturating_sub(s.late_fee_credit_cents)
                    .max(0);
                let max_past_due = due_before_snap
                    .saturating_add(uncredited_dated_fees)
                    .saturating_sub(s.total_paid_cents)
                    .max(0);
                if s.total_past_due_cents > max_past_due {
                    bill_conservation_ok = false;
                    bill_fail_detail = format!(
                        "Past due ({}¢) exceeds bills due before snapshot ({}¢) + uncredited dated fees ({}¢) - cash kept ({}¢) = {}¢.",
                        s.total_past_due_cents,
                        due_before_snap,
                        uncredited_dated_fees,
                        s.total_paid_cents,
                        max_past_due
                    );
                }
            }
        }
    }
    // Issue #140 & #167: Verify bill-vs-trace interest split parity on clean loans without IO-overpay moves,
    // opening unpaid interest, post-near-payoff residual settlement, unused-day/unearned interest credits,
    // dated-fee bill-gap credits (#48), or AMORTIZED added-interest bill-gap credits (#167).
    if bill_conservation_ok && total_slice_gap > 0 {
        let dated_fee_gap_cap = if input.fees_count_toward_delinquency {
            0
        } else {
            s.total_paid_fees_cents.saturating_sub(sum_bill_paid_fees).max(0)
        };
        let opening_paid_ahead_cap = input
            .opening
            .as_ref()
            .map(|o| o.paid_ahead_cents.max(0))
            .unwrap_or(0);
        let added_interest_cap = if input.billing_model == BillingModel::Amortized {
            let trace_unbilled_int: i64 = report
                .deposit_traces
                .iter()
                .filter(|t| t.active && t.applied_as_of_snapshot)
                .map(|t| {
                    let on_bills: i64 = t
                        .bill_allocations
                        .iter()
                        .map(|a| a.allocated_interest_cents)
                        .fold(0i64, i64::saturating_add);
                    t.allocated_interest_cents.saturating_sub(on_bills).max(0)
                })
                .fold(0i64, i64::saturating_add);
            let pos_adj_and_open: i64 = report
                .interest_adjustments
                .iter()
                .filter(|a| a.applied_as_of_snapshot)
                .map(|a| a.amount_cents.max(0))
                .fold(0i64, i64::saturating_add)
                .saturating_add(
                    input
                        .opening
                        .as_ref()
                        .map_or(0, |o| {
                            o.unpaid_interest_cents
                                .max(0)
                                .saturating_add(o.added_interest_cents.unwrap_or(0).max(0))
                        }),
                );
            trace_unbilled_int.min(pos_adj_and_open)
        } else {
            0
        };
        let max_explained_slice_gap = dated_fee_gap_cap
            .saturating_add(opening_paid_ahead_cap)
            .saturating_add(added_interest_cap);
        if total_slice_gap > max_explained_slice_gap {
            bill_conservation_ok = false;
            bill_fail_detail = format!(
                "Bill payment-slice gap ({}¢) exceeds explained cap ({}¢ = datedFees {}¢ + openingPaidAhead {}¢ + addedInterest {}¢).",
                total_slice_gap,
                max_explained_slice_gap,
                dated_fee_gap_cap,
                opening_paid_ahead_cap,
                added_interest_cap
            );
        }
    }
    let has_dated_fee_gap = !input.fees_count_toward_delinquency
        && report.deposit_traces.iter().any(|t| {
            t.active && t.applied_as_of_snapshot && {
                let per_term: i64 = t.bill_allocations.iter().map(|a| a.allocated_fees_cents).sum();
                t.allocated_fees_cents > per_term
            }
        });
    if bill_conservation_ok
        && input.opening.is_none()
        && s.unused_interest_credit_cents == 0
        && s.unearned_interest_paid_cents == 0
        && !has_dated_fee_gap
        && input.interest_only_periods == 0
        && !report.deposit_traces.iter().any(|t| {
            t.active && t.applied_as_of_snapshot && t.allocated_interest_cents < 0
        })
        && !report.accrual_lines.iter().any(|l| {
            matches!(
                l.note.as_deref(),
                Some("Amortized post-near-payoff accrual" | "Amortized near-payoff settlement")
            )
        })
        && report.summary.total_forgiven_cents == 0
        && report.summary.total_interest_adjustments_cents == 0
    {
        // `AMORTIZED`: interest paid ahead on a bill that a later `MODIFY` replaced pays open interest instead.
        // Compute exact unbilled P&I cash (`allocInt + allocPrin - excessPrin - baCash`) so tampering `ba_int` down
        // and `ba_prin` up still fails closed (#189).
        let last_modify: Option<Ymd> = if input.billing_model == BillingModel::Amortized {
            let snap_d = Ymd::parse(&input.snapshot_date);
            report
                .modifications
                .iter()
                .filter_map(|m| Ymd::parse(&m.effective_date))
                .filter(|&d| snap_d.is_none_or(|s| d <= s))
                .max()
        } else {
            None
        };
        let mut off_bills_sum = 0i64;
        for t in report.deposit_traces.iter().filter(|t| t.active && t.applied_as_of_snapshot) {
            if t.bill_allocations.is_empty() || t.allocated_interest_cents < 0 {
                continue;
            }
            let ba_int_raw: i64 = t.bill_allocations.iter().map(|a| a.allocated_interest_cents).sum();
            let ba_prin_raw: i64 = t.bill_allocations.iter().map(|a| a.allocated_principal_cents).sum();
            let ba_cash = ba_int_raw.saturating_add(ba_prin_raw);
            let paid_before = Ymd::parse(&t.effective_date).is_some_and(|d| last_modify.is_some_and(|m| d <= m));
            let off_bill_int = if paid_before {
                t.allocated_interest_cents
                    .saturating_add(t.allocated_principal_cents)
                    .saturating_sub(t.excess_to_principal_cents)
                    .saturating_sub(ba_cash)
                    .max(0)
            } else {
                0
            };
            off_bills_sum = off_bills_sum.saturating_add(off_bill_int);
            let prin_ok = off_bill_int == 0
                || ba_prin_raw.saturating_add(t.excess_to_principal_cents) == t.allocated_principal_cents;
            if ba_cash >= t.allocated_interest_cents
                && (ba_int_raw.saturating_add(off_bill_int) != t.allocated_interest_cents || !prin_ok)
            {
                bill_conservation_ok = false;
                bill_fail_detail = format!(
                    "Deposit {} billAllocations interest ({}¢ + offBill {}¢) or principal ({}¢ + excess {}¢) disagrees with trace (int={}¢, prin={}¢).",
                    t.deposit_id,
                    ba_int_raw,
                    off_bill_int,
                    ba_prin_raw,
                    t.excess_to_principal_cents,
                    t.allocated_interest_cents,
                    t.allocated_principal_cents
                );
                break;
            }
        }
        if bill_conservation_ok {
            let bills_int_sum: i64 = report.bills.iter().map(|b| b.paid_interest_cents).sum();
            let all_int_in_bills = report.deposit_traces.iter().filter(|t| t.active && t.applied_as_of_snapshot).all(|t| {
                t.allocated_interest_cents == 0
                    || t.bill_allocations
                        .iter()
                        .map(|a| a.allocated_interest_cents + a.allocated_principal_cents)
                        .sum::<i64>()
                        >= t.allocated_interest_cents
            });
            if all_int_in_bills && bills_int_sum.saturating_add(off_bills_sum) != s.total_paid_interest_cents {
                bill_conservation_ok = false;
                bill_fail_detail = format!(
                    "Sum of bill paidInterestCents ({}¢) + offBill ({}¢) disagrees with summary totalPaidInterestCents ({}¢).",
                    bills_int_sum, off_bills_sum, s.total_paid_interest_cents
                );
            }
        }
    }
    // Issue #189: Independently verify AMORTIZED post-MODIFY bill scheduled interest against
    // the real effective rate/suspension timeline so double-charged pre-agreement days or
    // dropped post-MODIFY rate/suspension changes cannot pass `INV_BILL_CONSERVATION`.
    if bill_conservation_ok
        && input.billing_model == BillingModel::Amortized
        && !report.modifications.is_empty()
        && input.opening.is_none()
        && input.interest_adjustments.is_empty()
        && input.balance_modifications.is_empty()
        && input.interest_only_periods == 0
        && s.total_refunded_cents == 0
        && s.unearned_interest_paid_cents == 0
        && s.set_aside_cents == 0
        && !input.changes.iter().any(|c| {
            matches!(
                c,
                ServicingChange::Skip { .. }
                    | ServicingChange::ReAge { .. }
                    | ServicingChange::AddToPrincipal { .. }
                    | ServicingChange::SetAside { .. }
                    | ServicingChange::Payment { .. }
                    | ServicingChange::Term { .. }
                    | ServicingChange::Cancel { .. }
                    | ServicingChange::Frequency { .. }
            ) || matches!(
                c,
                ServicingChange::Forgive {
                    interest_cents,
                    forgive_remaining,
                    ..
                } if *interest_cents > 0 || *forgive_remaining
            )
        })
    {
        let snap_opt = Ymd::parse(&input.snapshot_date);
        let as_known_opt = input
            .as_known_on_date
            .as_deref()
            .filter(|st| !st.trim().is_empty())
            .and_then(Ymd::parse);
        let is_known_chk = |entered: &Option<String>| -> bool {
            match (as_known_opt, entered) {
                (Some(k), Some(e)) if !e.trim().is_empty() => Ymd::parse(e).is_some_and(|ed| ed <= k),
                _ => true,
            }
        };
        let clamp_m = |rm: i64| -> i64 {
            let mut out = rm;
            if let Some(fl) = input.rate_floor_bps {
                out = out.max(fl.saturating_mul(100));
            }
            if let Some(cp) = input.rate_cap_bps {
                out = out.min(cp.saturating_mul(100));
            }
            out.clamp(0, 10_000_000)
        };
        let latest_mod = input
            .changes
            .iter()
            .filter_map(|c| match c {
                ServicingChange::Modify {
                    effective_date,
                    entered_date,
                    unpaid_interest,
                    past_due_bills,
                    first_due_date,
                    ..
                } if is_known_chk(entered_date) => {
                    let ed = Ymd::parse(effective_date)?;
                    let fdd = Ymd::parse(first_due_date)?;
                    if snap_opt.is_some_and(|sn| ed > sn) {
                        return None;
                    }
                    Some((ed, *unpaid_interest, *past_due_bills, fdd))
                }
                _ => None,
            })
            .max_by_key(|&(ed, _, _, _)| ed);
        if let (Some(start_d), Some(base_raw), Some((mv_eff, mv_ui, _, mv_first_due))) = (
            Ymd::parse(&input.start_date),
            resolve_rate_millionths(input.annual_rate_bps, input.annual_rate_pct).ok(),
            latest_mod,
        ) {
            if let Ok(rt) = build_effective_rate_timeline(input, clamp_m(base_raw), as_known_opt, &clamp_m) {
                let active_freq_at_mod = input
                    .changes
                    .iter()
                    .filter_map(|c| match c {
                        ServicingChange::Frequency {
                            effective_date,
                            entered_date,
                            payment_frequency,
                            ..
                        } if is_known_chk(entered_date) => {
                            let ed = Ymd::parse(effective_date)?;
                            (ed <= mv_eff && snap_opt.is_none_or(|sn| ed <= sn))
                                .then_some((ed, *payment_frequency))
                        }
                        _ => None,
                    })
                    .max_by_key(|&(ed, _)| ed)
                    .map(|(_, f)| f)
                    .unwrap_or(input.payment_frequency);
                let ppy = active_freq_at_mod.periods_per_year_u32();
                let use_anc = matches!(
                    active_freq_at_mod,
                    PaymentFrequency::Monthly | PaymentFrequency::SemiMonthly
                ) || input.convention == DayCountConvention::ActualActualIcma;
                let loan_anchor_day = input
                    .opening
                    .as_ref()
                    .and_then(|op| {
                        op.due_day
                            .or_else(|| Ymd::parse(&op.next_due_date).map(|d| d.day))
                    })
                    .or(input.due_day)
                    .or_else(|| {
                        input
                            .first_due_date
                            .as_deref()
                            .and_then(Ymd::parse)
                            .map(|d| d.day)
                    })
                    .unwrap_or(start_d.day);
                let forgive_dates: Vec<Ymd> = input
                    .changes
                    .iter()
                    .filter_map(|c| match c {
                        ServicingChange::Forgive {
                            effective_date,
                            entered_date,
                            principal_cents,
                            ..
                        } if *principal_cents > 0 && is_known_chk(entered_date) => Ymd::parse(effective_date),
                        _ => None,
                    })
                    .filter(|&fd| snap_opt.is_none_or(|sn| fd <= sn))
                    .collect();
                if let Some(first_idx) = report
                    .bills
                    .iter()
                    .position(|b| Ymd::parse(&b.period_start) == Some(mv_eff))
                {
                    let has_unpaid_or_cleared_before = report.bills.iter().take(first_idx).any(|b| {
                        b.remaining_due_cents > 0
                            || b.opening_balance_cents.saturating_sub(b.paid_principal_cents)
                                != b.closing_balance_cents
                    });
                    let fb = &report.bills[first_idx];
                    if let Some(fb_due) = Ymd::parse(&fb.due_date) {
                        let (prev_due, prev_bal, prev_anc_day) = if first_idx > 0 {
                            let pb = &report.bills[first_idx - 1];
                            let pd = Ymd::parse(&pb.due_date).unwrap_or(start_d);
                            let moved_to_pd = input.changes.iter().find_map(|c| match c {
                                ServicingChange::DueDate {
                                    effective_date,
                                    entered_date,
                                    due_date,
                                    new_due_date,
                                    due_day,
                                    ..
                                } if is_known_chk(entered_date) => {
                                    let ed = Ymd::parse(effective_date)?;
                                    let td = Ymd::parse(due_date)?;
                                    let nd = Ymd::parse(new_due_date)?;
                                    (snap_opt.is_none_or(|sn| ed <= sn) && td >= ed && nd == pd)
                                        .then_some(due_day.unwrap_or(nd.day))
                                }
                                _ => None,
                            });
                            let pa = if let Some(ma) = moved_to_pd {
                                ma
                            } else if pd.day == crate::date::days_in_month(pd.year, pd.month) && pd.day < 31 {
                                if first_idx >= 2 {
                                    Ymd::parse(&report.bills[first_idx - 2].due_date)
                                        .map(|d| d.day)
                                        .unwrap_or(loan_anchor_day)
                                        .max(pd.day)
                                } else {
                                    loan_anchor_day.max(pd.day)
                                }
                            } else {
                                pd.day
                            };
                            (pd, pb.closing_balance_cents, pa)
                        } else {
                            (start_d, input.principal_cents, start_d.day)
                        };
                        let forgive_in_pre = forgive_dates.iter().any(|&fd| fd > prev_due && fd <= mv_eff);
                        let principal_removed_on = |during: &dyn Fn(Ymd) -> bool| -> i64 {
                            input
                                .changes
                                .iter()
                                .filter_map(|c| match c {
                                    ServicingChange::Forgive {
                                        effective_date,
                                        entered_date,
                                        principal_cents,
                                        ..
                                    }
                                    | ServicingChange::SetAside {
                                        effective_date,
                                        entered_date,
                                        principal_cents,
                                        ..
                                    } if *principal_cents > 0 && is_known_chk(entered_date) => {
                                        let fd = Ymd::parse(effective_date)?;
                                        (during(fd) && snap_opt.is_none_or(|sn| fd <= sn)).then_some(*principal_cents)
                                    }
                                    _ => None,
                                })
                                .fold(0i64, i64::saturating_add)
                        };
                        let forgiven_when = |during: &dyn Fn(Ymd) -> bool| -> i64 {
                            input
                                .changes
                                .iter()
                                .filter_map(|c| match c {
                                    ServicingChange::Forgive {
                                        effective_date,
                                        entered_date,
                                        principal_cents,
                                        ..
                                    } if *principal_cents > 0 && is_known_chk(entered_date) => {
                                        let fd = Ymd::parse(effective_date)?;
                                        (during(fd) && snap_opt.is_none_or(|sn| fd <= sn)).then_some(*principal_cents)
                                    }
                                    _ => None,
                                })
                                .fold(0i64, i64::saturating_add)
                        };
                        // Principal forgiven/set-aside on the last due date is not in that bill's closing balance yet (#200).
                        let prev_bal = prev_bal.saturating_sub(principal_removed_on(&|fd| fd == prev_due));
                        let forgive_in_post_cents = forgiven_when(&|fd| fd > mv_eff && fd < fb_due);
                        let forgive_in_post = forgive_in_post_cents > 0;
                        let mod_pair = PaymentFrequency::semi_monthly_pair_after(first_due_days(input), mv_first_due);
                        let mod_anc = active_freq_at_mod.month_end_due_day(input.convention, mv_first_due.day, mod_pair);
                        if !has_unpaid_or_cleared_before {
                            // `before`: the code that the days up to the agreement were counted with (#210).
                            let anc_from = |agreed: Ymd, before: Option<u8>| {
                                if input.convention == DayCountConvention::Thirty360Us {
                                    if !use_anc {
                                        Some(encode_us30_anchor(0, mod_anc >= 30))
                                    } else {
                                        Some(encode_us30_anchor(
                                            mod_anc,
                                            us30_rest_clamps_31st(before, agreed, fb_due, mod_anc),
                                        ))
                                    }
                                } else if use_anc {
                                    Some(mod_anc)
                                } else {
                                    None
                                }
                            };
                            let anc_pre = if input.convention == DayCountConvention::Thirty360Us {
                                if !use_anc {
                                    Some(encode_us30_anchor(0, prev_anc_day >= 30))
                                } else {
                                    let clamp_pre = if first_idx > 0
                                        && prev_due.month == 2
                                        && prev_due.day == crate::date::days_in_month(prev_due.year, 2)
                                        && prev_anc_day > prev_due.day
                                    {
                                        prev_anc_day.min(30) >= 30
                                    } else {
                                        prev_due.day >= 30
                                    };
                                    Some(encode_us30_anchor(prev_anc_day, clamp_pre))
                                }
                            } else if use_anc {
                                Some(prev_anc_day)
                            } else {
                                None
                            };
                            // All agreements of this period, in order (#200). From each one on the days count
                            // on its new balance, and one that adds or forgives unpaid interest settles prior days.
                            let mut agreed: Vec<(Ymd, ModifyUnpaidInterestRule, i64)> = input
                                .changes
                                .iter()
                                .filter_map(|c| match c {
                                    ServicingChange::Modify {
                                        id,
                                        effective_date,
                                        entered_date,
                                        unpaid_interest,
                                        ..
                                    } if is_known_chk(entered_date) => {
                                        let day = Ymd::parse(effective_date).filter(|&d| d > prev_due && d <= mv_eff)?;
                                        let after = report.modifications.iter().find(|m| m.id == *id)?;
                                        Some((day, *unpaid_interest, after.new_principal_cents))
                                    }
                                    _ => None,
                                })
                                .collect();
                            agreed.sort_by_key(|a| a.0);
                            let (mut pre_int, mut pre_bal, mut pre_from, mut anc, mut ran_agreed) = (0i64, prev_bal, prev_due, anc_pre, false);
                            for (day, unpaid_interest, new_balance) in agreed {
                                ran_agreed = true;
                                pre_int = if unpaid_interest == ModifyUnpaidInterestRule::Keep && pre_bal > 0 {
                                    accrue_across_rates_and_anchors(
                                        pre_bal,
                                        pre_from,
                                        day,
                                        rt.base_rate_m,
                                        &rt.effective_schedule,
                                        input.convention,
                                        input.rounding_mode,
                                        anc,
                                        &[],
                                        ppy,
                                        None,
                                        None,
                                    )
                                    .map(|(v, _)| pre_int.saturating_add(v))
                                    .unwrap_or(pre_int)
                                } else {
                                    0
                                };
                                (pre_bal, pre_from, anc) = (new_balance, day, anc_from(day, anc));
                            }
                            let anc_post = if ran_agreed && pre_from == mv_eff { anc } else { anc_from(mv_eff, anc) };
                            if mv_ui != ModifyUnpaidInterestRule::Keep || forgive_in_pre {
                                pre_int = 0;
                            }
                            if fb.opening_balance_cents > 0 && fb.scheduled_principal_cents > 0 && !forgive_in_pre {
                                let post_basis = fb.opening_balance_cents.saturating_add(forgive_in_post_cents);
                                if let Ok((post_int, _)) = accrue_across_rates_and_anchors(
                                    post_basis,
                                    mv_eff,
                                    fb_due,
                                    rt.base_rate_m,
                                    &rt.effective_schedule,
                                    input.convention,
                                    input.rounding_mode,
                                    anc_post,
                                    &[],
                                    ppy,
                                    None,
                                    None,
                                ) {
                                    let has_dep_in_pre = report.deposit_traces.iter().any(|t| {
                                        if !t.active || !t.applied_as_of_snapshot {
                                            return false;
                                        }
                                        let ba_cash: i64 = t
                                            .bill_allocations
                                            .iter()
                                            .map(|a| a.allocated_interest_cents.saturating_add(a.allocated_principal_cents))
                                            .sum();
                                        let has_off_bill = t
                                            .allocated_interest_cents
                                            .saturating_add(t.allocated_principal_cents)
                                            .saturating_sub(t.excess_to_principal_cents)
                                            > ba_cash;
                                        Ymd::parse(&t.effective_date).is_some_and(|d| {
                                            (d > prev_due && d <= mv_eff)
                                                || (d == prev_due && (t.excess_to_principal_cents > 0 || has_off_bill))
                                        })
                                    });
                                    let off_bill_int_le_mv: i64 = report
                                        .deposit_traces
                                        .iter()
                                        .filter(|t| {
                                            t.active
                                                && t.applied_as_of_snapshot
                                                && Ymd::parse(&t.effective_date).is_some_and(|d| d <= mv_eff)
                                        })
                                        .map(|t| {
                                            let ba_int: i64 = t
                                                .bill_allocations
                                                .iter()
                                                .map(|a| a.allocated_interest_cents)
                                                .fold(0i64, i64::saturating_add);
                                            t.allocated_interest_cents.saturating_sub(ba_int).max(0)
                                        })
                                        .fold(0i64, i64::saturating_add);
                                    let opening_prepaid_int_avail: i64 = input.opening.as_ref().map_or(0, |op| {
                                        let pp_sum: i64 = op
                                            .prepaid_future_periods
                                            .iter()
                                            .map(|p| p.paid_interest_cents.max(0))
                                            .fold(0i64, i64::saturating_add);
                                        op.paid_ahead_cents.max(0).saturating_add(pp_sum)
                                    });
                                    let max_released_int =
                                        off_bill_int_le_mv.saturating_add(opening_prepaid_int_avail);
                                    let exp = pre_int.saturating_add(post_int);
                                    if forgive_in_post {
                                        if fb.scheduled_interest_cents > exp.saturating_add(2) {
                                            bill_conservation_ok = false;
                                            bill_fail_detail = format!(
                                                "AMORTIZED post-MODIFY bill #{} interest ({}¢) exceeds pre+post ceiling ({}¢ = {}¢ + {}¢) (#189).",
                                                fb.bill_no, fb.scheduled_interest_cents, exp, pre_int, post_int
                                            );
                                        }
                                    } else if has_dep_in_pre {
                                        if fb.scheduled_interest_cents < post_int.saturating_sub(2)
                                            || fb.scheduled_interest_cents > exp.saturating_add(2)
                                        {
                                            bill_conservation_ok = false;
                                            bill_fail_detail = format!(
                                                "AMORTIZED post-MODIFY bill #{} interest ({}¢) outside [post={}¢, pre+post={}¢] (#189).",
                                                fb.bill_no, fb.scheduled_interest_cents, post_int, exp
                                            );
                                        }
                                    } else if max_released_int > 0 {
                                        let floor = pre_int
                                            .saturating_sub(max_released_int)
                                            .saturating_add(post_int)
                                            .saturating_sub(2);
                                        if fb.scheduled_interest_cents < floor
                                            || fb.scheduled_interest_cents > exp.saturating_add(2)
                                        {
                                            bill_conservation_ok = false;
                                            bill_fail_detail = format!(
                                                "AMORTIZED post-MODIFY bill #{} interest ({}¢) outside [floor={}¢, pre+post={}¢] with released prepaid interest cap {}¢ (#189).",
                                                fb.bill_no, fb.scheduled_interest_cents, floor, exp, max_released_int
                                            );
                                        }
                                    } else if (fb.scheduled_interest_cents - exp).abs() > 2 {
                                        bill_conservation_ok = false;
                                        bill_fail_detail = format!(
                                            "AMORTIZED post-MODIFY bill #{} interest ({}¢) disagrees with independent pre+post accrual ({}¢ = {}¢ + {}¢) (#189).",
                                            fb.bill_no, fb.scheduled_interest_cents, exp, pre_int, post_int
                                        );
                                    }
                                }
                            }
                        }
                        if bill_conservation_ok
                            && fb.scheduled_principal_cents > 0
                            && fb_due > mv_eff
                            && !forgive_in_post
                        {
                            let due_move_after_mod = |orig_due: Ymd, actual_due: Ymd| -> Option<u8> {
                                input.changes.iter().filter_map(|c| match c {
                                    ServicingChange::DueDate {
                                        effective_date,
                                        entered_date,
                                        due_date,
                                        new_due_date,
                                        due_day,
                                        ..
                                    } if is_known_chk(entered_date) => {
                                        let ed = Ymd::parse(effective_date)?;
                                        let dd = Ymd::parse(due_date)?;
                                        let nd = Ymd::parse(new_due_date)?;
                                        (ed > mv_eff
                                            && snap_opt.is_none_or(|sn| ed <= sn)
                                            && (dd == orig_due || nd == actual_due))
                                            .then_some(due_day.unwrap_or(nd.day))
                                    }
                                    _ => None,
                                }).next_back()
                            };
                            let mut sub_anc = due_move_after_mod(mv_first_due, fb_due).unwrap_or(mod_anc);
                            let mut prev_close = fb.closing_balance_cents;
                            let mut prev_ok = true;
                            for sb in report.bills.iter().skip(first_idx + 1) {
                                if !prev_ok || sb.scheduled_principal_cents <= 0 || sb.opening_balance_cents <= 0 {
                                    break;
                                }
                                if sb.opening_balance_cents != prev_close {
                                    break;
                                }
                                let (Some(sp), Some(sd)) = (Ymd::parse(&sb.period_start), Ymd::parse(&sb.due_date)) else {
                                    break;
                                };
                                if sd <= sp {
                                    prev_close = sb.closing_balance_cents;
                                    continue;
                                }
                                if forgive_dates.iter().any(|&fd| fd > sp && fd < sd) {
                                    prev_ok = false;
                                    continue;
                                }
                                let anc_sub = if input.convention == DayCountConvention::Thirty360Us {
                                    if !use_anc {
                                        Some(encode_us30_anchor(0, sub_anc >= 30))
                                    } else {
                                        Some(encode_us30_anchor(sub_anc, sub_anc >= 30))
                                    }
                                } else if use_anc {
                                    Some(sub_anc)
                                } else {
                                    None
                                };
                                if let Ok((exp_sub, _)) = accrue_across_rates_and_anchors(
                                    sb.opening_balance_cents,
                                    sp,
                                    sd,
                                    rt.base_rate_m,
                                    &rt.effective_schedule,
                                    input.convention,
                                    input.rounding_mode,
                                    anc_sub,
                                    &[],
                                    ppy,
                                    None,
                                    None,
                                ) {
                                    if (sb.scheduled_interest_cents - exp_sub).abs() > 2 {
                                        bill_conservation_ok = false;
                                        bill_fail_detail = format!(
                                            "AMORTIZED post-MODIFY bill #{} ({} -> {}) interest ({}¢) disagrees with effective rate timeline ({}¢) (#189).",
                                            sb.bill_no, sp, sd, sb.scheduled_interest_cents, exp_sub
                                        );
                                        break;
                                    }
                                }
                                if let Some(moved_a) = due_move_after_mod(sd, sd) {
                                    sub_anc = moved_a;
                                }
                                prev_close = sb.closing_balance_cents;
                            }
                        }
                    }
                }
            }
        }
    }
    // Issue #107: Verify MONTHLY_ON_BALANCE bills paid cleanly on their due date agree with deposit traces.
    if bill_conservation_ok
        && input.billing_model == BillingModel::MonthlyOnBalance
        && report.summary.total_forgiven_cents == 0
        && report.summary.total_interest_adjustments_cents == 0
        && input.opening.is_none()
        && !report.highlights.has_skipped_periods
    {
        for b in &report.bills {
            if b.payments.len() != 1 || b.remaining_due_cents != 0 || b.balance_mod_cents != 0 {
                continue;
            }
            let p = &b.payments[0];
            // Money moved here from an earlier IO bill is not in this payment's trace (#119).
            if p.effective_date != b.due_date || p.allocated_fees_cents != 0 || p.total_cents != b.total_paid_cents {
                continue;
            }
            if let Some(t) = report.deposit_traces.iter().find(|t| {
                t.active
                    && t.applied_as_of_snapshot
                    && t.deposit_id == p.deposit_id
                    && t.effective_date == b.due_date
                    // Interest of a bill closed by `RE_AGE` is collected with a later bill, on top of that bill's own (#131).
                    && !(has_re_age && t.allocated_interest_cents > b.paid_interest_cents)
                    && t.bills_touched.len() == 1
                    && t.bills_touched[0] == b.bill_no
                    && t.allocated_fees_cents == 0
                    && t.excess_to_principal_cents == 0
                    && t.unallocated_excess_cents == 0
                    && t.loan_principal_before_cents == b.opening_balance_cents
            }) {
                // Interest pushed out of an earlier payment by a dated fee is collected here on top (#123, #122).
                let pushed_out: i64 = if input.fees_count_toward_delinquency {
                    0
                } else {
                    report
                        .deposit_traces
                        .iter()
                        .filter(|e| e.active && e.effective_date < t.effective_date)
                        .filter(|e| {
                            !input
                                .deposits
                                .iter()
                                .find(|d| d.id == e.deposit_id)
                                .is_some_and(crate::servicing::fees_only)
                        })
                        .map(|e| {
                            let per_term: i64 = e
                                .bill_allocations
                                .iter()
                                .map(|ba| ba.allocated_fees_cents)
                                .sum();
                            (e.allocated_fees_cents - per_term).max(0)
                        })
                        .sum()
                };
                // Interest set aside in `(period_start, due_date]` may still be in the bill while no longer owed when the payment arrives (#134).
                let set_aside_int: i64 = input
                    .changes
                    .iter()
                    .filter_map(|c| match c {
                        ServicingChange::SetAside { effective_date, interest_cents, .. }
                            if effective_date.as_str() > b.period_start.as_str()
                                && effective_date.as_str() <= b.due_date.as_str() =>
                        {
                            Some(*interest_cents)
                        }
                        _ => None,
                    })
                    .sum();
                let older_int = t.allocated_interest_cents - b.paid_interest_cents;
                if !(-set_aside_int..=pushed_out).contains(&older_int)
                    || b.paid_principal_cents - t.allocated_principal_cents != older_int
                {
                    bill_conservation_ok = false;
                    bill_fail_detail = format!(
                        "Bill #{} MOB paid split (int={}¢, prin={}¢) disagrees with deposit {} trace (int={}¢, prin={}¢).",
                        b.bill_no,
                        b.paid_interest_cents,
                        b.paid_principal_cents,
                        t.deposit_id,
                        t.allocated_interest_cents,
                        t.allocated_principal_cents
                    );
                    break;
                }
            }
        }
    }
    // #191: Active post-agreement `SKIP` and `DUE_DATE` changes must be reflected on the schedule.
    if bill_conservation_ok && input.opening.is_none() {
        let snap_opt = Ymd::parse(&input.snapshot_date);
        let as_known_opt = input
            .as_known_on_date
            .as_deref()
            .filter(|st| !st.trim().is_empty())
            .and_then(Ymd::parse);
        let is_known_chk = |entered: &Option<String>| -> bool {
            match (as_known_opt, entered) {
                (Some(k), Some(e)) if !e.trim().is_empty() => Ymd::parse(e).is_some_and(|ed| ed <= k),
                _ => true,
            }
        };
        if let Some(snap_d) = snap_opt {
            let agreement_effs: Vec<Ymd> = input
                .changes
                .iter()
                .filter_map(|c| match c {
                    ServicingChange::Modify { effective_date, entered_date, .. }
                    | ServicingChange::Frequency { effective_date, entered_date, .. }
                        if is_known_chk(entered_date) =>
                    {
                        Ymd::parse(effective_date).filter(|&d| d <= snap_d)
                    }
                    _ => None,
                })
                .collect();
            let last_bill_idx = report.bills.len().saturating_sub(1);
            for ch in &input.changes {
                match ch {
                    ServicingChange::Skip { id, effective_date, entered_date, due_date, .. }
                        if is_known_chk(entered_date) =>
                    {
                        let (Some(eff), Some(td)) = (Ymd::parse(effective_date), Ymd::parse(due_date)) else {
                            continue;
                        };
                        if eff > snap_d || td < eff || agreement_effs.iter().any(|&a| a >= eff) {
                            continue;
                        }
                        if report.warnings.iter().any(|w| {
                            matches!(w.code.as_str(), "SKIP_ALREADY_PAID" | "CHANGE_AFTER_DUE_DATE")
                                && w.id.as_deref() == Some(id.as_str())
                        }) {
                            continue;
                        }
                        let moved_later = input.changes.iter().any(|other| match other {
                            ServicingChange::DueDate {
                                effective_date: o_eff,
                                entered_date: o_ent,
                                due_date: o_dd,
                                ..
                            } if is_known_chk(o_ent) => {
                                Ymd::parse(o_eff).is_some_and(|oe| oe >= eff && oe <= snap_d)
                                    && Ymd::parse(o_dd) == Some(td)
                            }
                            _ => false,
                        });
                        if moved_later {
                            continue;
                        }
                        if let Some((bi, b)) = report
                            .bills
                            .iter()
                            .enumerate()
                            .find(|(_, b)| b.due_date == *due_date)
                        {
                            if bi < last_bill_idx
                                && (b.scheduled_interest_cents != 0 || b.scheduled_principal_cents != 0)
                            {
                                bill_conservation_ok = false;
                                bill_fail_detail = format!(
                                    "Active SKIP '{}' for {} was ignored (bill #{} scheduled interest={}¢, principal={}¢) (#191).",
                                    id, due_date, b.bill_no, b.scheduled_interest_cents, b.scheduled_principal_cents
                                );
                                break;
                            }
                        }
                    }
                    ServicingChange::DueDate { id, effective_date, entered_date, due_date, new_due_date, .. }
                        if is_known_chk(entered_date) =>
                    {
                        let (Some(eff), Some(td), Some(nd)) = (
                            Ymd::parse(effective_date),
                            Ymd::parse(due_date),
                            Ymd::parse(new_due_date),
                        ) else {
                            continue;
                        };
                        if eff > snap_d || td < eff || agreement_effs.iter().any(|&a| a >= eff) {
                            continue;
                        }
                        if report.warnings.iter().any(|w| {
                            w.code == "CHANGE_AFTER_DUE_DATE" && w.id.as_deref() == Some(id.as_str())
                        }) {
                            continue;
                        }
                        let moved_again = input.changes.iter().any(|other| match other {
                            ServicingChange::DueDate {
                                id: oid,
                                effective_date: o_eff,
                                entered_date: o_ent,
                                due_date: o_dd,
                                ..
                            } if oid != id && is_known_chk(o_ent) => {
                                Ymd::parse(o_eff).is_some_and(|oe| oe >= eff && oe <= snap_d)
                                    && Ymd::parse(o_dd) == Some(nd)
                            }
                            _ => false,
                        });
                        if moved_again {
                            continue;
                        }
                        if !report.bills.iter().any(|b| b.due_date == *new_due_date) {
                            bill_conservation_ok = false;
                            bill_fail_detail = format!(
                                "Active DUE_DATE '{}' moving {} -> {} was ignored (no bill due on {}) (#191).",
                                id, due_date, new_due_date, new_due_date
                            );
                            break;
                        }
                    }
                    _ => {}
                }
            }
            // #193: Closing snapshot integrity checks for pending SKIPs and DSI/MOB accrued interest reconciliation.
            if bill_conservation_ok && !report.highlights.is_paid_in_full {
                let cs = &report.closing_snapshot;
                let cs_next_due = Ymd::parse(&cs.next_due_date);
                for pc in &cs.pending_changes {
                    if let ServicingChange::Skip { id, due_date, .. } = pc {
                        let ok = cs.payments_left > 0
                            && cs_next_due
                                .zip(Ymd::parse(due_date))
                                .is_some_and(|(nd, sd)| nd <= sd);
                        if !ok {
                            bill_conservation_ok = false;
                            bill_fail_detail = format!(
                                "closingSnapshot.nextDueDate ({}) advanced past pending SKIP '{}' dueDate ({}) or paymentsLeft ({}) is 0 (#193).",
                                cs.next_due_date, id, due_date, cs.payments_left
                            );
                            break;
                        }
                    }
                }
                // #195: Pending DUE_DATE for a bill after `nextDueDate` and active temporary RATE
                // (`until > snapshot`, not superseded by a later MODIFY with rate) must be carried in `pendingChanges`.
                if bill_conservation_ok {
                    let last_agreement_eff = input
                        .changes
                        .iter()
                        .filter_map(|c| match c {
                            ServicingChange::Modify { effective_date, entered_date, .. }
                            | ServicingChange::Frequency { effective_date, entered_date, .. }
                                if is_known_chk(entered_date) =>
                            {
                                Ymd::parse(effective_date).filter(|&d| d <= snap_d)
                            }
                            _ => None,
                        })
                        .max();
                    let cs_fi = report.bills.iter().position(|b| b.due_date == cs.next_due_date);
                    for ch in &input.changes {
                        match ch {
                            ServicingChange::DueDate { id, effective_date, due_date, entered_date, .. }
                                if is_known_chk(entered_date) =>
                            {
                                let eff = Ymd::parse(effective_date);
                                let target = Ymd::parse(due_date);
                                let needs_carry = eff.is_some_and(|d| {
                                    d <= snap_d && last_agreement_eff.is_none_or(|a| d > a)
                                }) && target.is_some_and(|td| td > snap_d)
                                    && cs_fi.is_some_and(|fi| {
                                        !report.bills[fi].change_ids.contains(id)
                                            && report.bills[fi + 1..]
                                                .iter()
                                                .any(|b| b.change_ids.contains(id))
                                    });
                                if needs_carry
                                    && !cs.pending_changes.iter().any(|p| {
                                        matches!(p, ServicingChange::DueDate { id: pid, .. } if pid == id)
                                    })
                                {
                                    bill_conservation_ok = false;
                                    bill_fail_detail = format!(
                                        "closingSnapshot.pendingChanges dropped pending DUE_DATE '{}' (dueDate {}) (#195).",
                                        id, due_date
                                    );
                                    break;
                                }
                            }
                            ServicingChange::Rate {
                                id,
                                effective_date,
                                entered_date,
                                until: Some(until),
                                ..
                            } if is_known_chk(entered_date) => {
                                let eff = Ymd::parse(effective_date);
                                let u_d = Ymd::parse(until);
                                let superseded_by_modify = eff.is_some_and(|re| {
                                    input.changes.iter().any(|mc| match mc {
                                        ServicingChange::Modify {
                                            effective_date: me_s,
                                            entered_date: ment,
                                            annual_rate_pct,
                                            annual_rate_bps,
                                            ..
                                        } if is_known_chk(ment)
                                            && (annual_rate_pct.is_some() || annual_rate_bps.is_some()) =>
                                        {
                                            Ymd::parse(me_s).is_some_and(|me| me <= snap_d && me >= re)
                                        }
                                        _ => false,
                                    })
                                });
                                let needs_carry = !superseded_by_modify
                                    && eff.is_some_and(|d| {
                                        d <= snap_d && last_agreement_eff.is_none_or(|a| d > a)
                                    })
                                    && u_d.is_some_and(|ud| ud > snap_d);
                                if needs_carry
                                    && !cs.pending_changes.iter().any(|p| {
                                        matches!(p, ServicingChange::Rate { id: pid, .. } if pid == id)
                                    })
                                {
                                    bill_conservation_ok = false;
                                    bill_fail_detail = format!(
                                        "closingSnapshot.pendingChanges dropped active temporary RATE '{}' (until {}) (#195).",
                                        id, until
                                    );
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                let cancel_active = input.changes.iter().any(|c| match c {
                    ServicingChange::Cancel { effective_date, entered_date, .. }
                        if is_known_chk(entered_date) =>
                    {
                        Ymd::parse(effective_date).is_some_and(|cd| cd <= snap_d)
                    }
                    _ => false,
                });
                let only_skip_or_payment_pending = cs
                    .pending_changes
                    .iter()
                    .all(|c| matches!(c, ServicingChange::Skip { .. } | ServicingChange::Payment { .. }));
                if bill_conservation_ok && !cancel_active && only_skip_or_payment_pending {
                    let expected = report.summary.accrued_interest_to_snapshot_cents;
                    match input.billing_model {
                        BillingModel::DailySimpleInterest => {
                            let got = cs
                                .unpaid_interest_cents
                                .saturating_add(cs.next_bill_deferred_interest_cents)
                                .saturating_add(cs.at_end_deferred_interest_cents)
                                .max(0);
                            if got != expected {
                                bill_conservation_ok = false;
                                bill_fail_detail = format!(
                                    "closingSnapshot DSI interest sum ({}¢ = unpaid {} + nextBill {} + atEnd {}) != accruedInterestToSnapshotCents ({}¢) (#193).",
                                    got,
                                    cs.unpaid_interest_cents,
                                    cs.next_bill_deferred_interest_cents,
                                    cs.at_end_deferred_interest_cents,
                                    expected
                                );
                            }
                        }
                        BillingModel::MonthlyOnBalance if !input.credit_unused_days_on_payoff => {
                            let got = cs
                                .unpaid_interest_cents
                                .saturating_add(cs.next_bill_deferred_interest_cents)
                                .saturating_add(cs.at_end_deferred_interest_cents)
                                .saturating_add(cs.accrued_since_due_date_cents)
                                .max(0);
                            if got != expected {
                                bill_conservation_ok = false;
                                bill_fail_detail = format!(
                                    "closingSnapshot MOB interest sum ({}¢ = unpaid {} + nextBill {} + atEnd {} + stub {}) != accruedInterestToSnapshotCents ({}¢) (#193).",
                                    got,
                                    cs.unpaid_interest_cents,
                                    cs.next_bill_deferred_interest_cents,
                                    cs.at_end_deferred_interest_cents,
                                    cs.accrued_since_due_date_cents,
                                    expected
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    invariants.push(FormalInvariantCheck {
        id: "INV_BILL_CONSERVATION".into(),
        law: "paid_fees + paid_interest + paid_principal == total_paid && (is_paid_in_full ? remaining == 0 && status == PAID && total_paid <= total_due + fees : total_paid + remaining == total_due)".into(),
        passed: bill_conservation_ok,
        verifier: "rust-core-runtime".into(),
        detail: if bill_conservation_ok {
            format!("Verified across all {} scheduled bills with 0¢ drift.", report.bills.len())
        } else {
            bill_fail_detail
        },
    });

    // 2. Deposit-level cash conservation, summary paid totals, & zero negative amortization
    let mut cash_ok = true;
    let mut non_neg_amort_ok = true;
    let mut cash_detail = String::new();
    let mut sum_trace_fees = 0i64;
    let mut sum_trace_int = 0i64;
    let mut sum_trace_prin = 0i64;
    let mut sum_trace_excess = 0i64;
    let mut sum_trace_held = 0i64;
    let has_adhoc_refund_in_traces = report.deposit_traces.iter().any(|t| {
        t.applied_as_of_snapshot
            && input
                .deposits
                .iter()
                .any(|d| d.id == t.deposit_id && d.is_adhoc_refund)
    });
    for t in &report.deposit_traces {
        if !t.active || !t.applied_as_of_snapshot {
            if t.active && t.held_until_due_date.is_some() {
                let held_net = t.gross_amount_cents.checked_sub(t.refunded_cents);
                if t.net_applied_cents != 0 || t.unallocated_excess_cents != 0 {
                    cash_ok = false;
                    cash_detail = format!(
                        "Held deposit {} reported non-zero applied ({}) or excess ({}).",
                        t.deposit_id, t.net_applied_cents, t.unallocated_excess_cents
                    );
                    break;
                }
                match held_net.and_then(|v| sum_trace_held.checked_add(v)) {
                    Some(v) => sum_trace_held = v,
                    None => {
                        cash_ok = false;
                        cash_detail = "Overflow summing held deposit traces.".into();
                        break;
                    }
                }
            }
            continue;
        }
        let allocated_to_buckets = t
            .allocated_fees_cents
            .checked_add(t.allocated_interest_cents)
            .and_then(|v| v.checked_add(t.allocated_principal_cents));
        let total_accounted = allocated_to_buckets
            .and_then(|v| v.checked_add(t.unallocated_excess_cents));
        let net_cash = t.gross_amount_cents.checked_sub(t.refunded_cents);
        if allocated_to_buckets != Some(t.net_applied_cents) || total_accounted != net_cash {
            cash_ok = false;
            cash_detail = format!(
                "Deposit {} allocated {:?}¢ (expected netApplied {}¢) or total {:?}¢ != netCash {:?}¢",
                t.deposit_id, allocated_to_buckets, t.net_applied_cents, total_accounted, net_cash
            );
            break;
        }
        sum_trace_excess = match sum_trace_excess.checked_add(t.unallocated_excess_cents) {
            Some(v) => v,
            None => {
                cash_ok = false;
                cash_detail = "Overflow summing deposit trace unallocated excess.".into();
                break;
            }
        };
        sum_trace_fees = match sum_trace_fees.checked_add(t.allocated_fees_cents) {
            Some(v) => v,
            None => {
                cash_ok = false;
                cash_detail = "Overflow summing deposit trace fees.".into();
                break;
            }
        };
        sum_trace_int = match sum_trace_int.checked_add(t.allocated_interest_cents) {
            Some(v) => v,
            None => {
                cash_ok = false;
                cash_detail = "Overflow summing deposit trace interest.".into();
                break;
            }
        };
        sum_trace_prin = match sum_trace_prin.checked_add(t.allocated_principal_cents) {
            Some(v) => v,
            None => {
                cash_ok = false;
                cash_detail = "Overflow summing deposit trace principal.".into();
                break;
            }
        };
        let is_adhoc_refund_trace = t.gross_amount_cents > 0
            && t.refunded_cents == t.gross_amount_cents
            && t.net_applied_cents == 0
            && input
                .deposits
                .iter()
                .any(|d| d.id == t.deposit_id && d.is_adhoc_refund);
        if !is_adhoc_refund_trace && t.loan_principal_after_cents > t.loan_principal_before_cents {
            non_neg_amort_ok = false;
        }
    }
    if cash_ok {
        let sum_total_paid = sum_trace_fees
            .checked_add(sum_trace_int)
            .and_then(|v| v.checked_add(sum_trace_prin));
        if sum_trace_fees != s.total_paid_fees_cents
            || sum_trace_int != s.total_paid_interest_cents
            || sum_trace_prin != s.total_paid_principal_cents
            || sum_total_paid != Some(s.total_paid_cents)
        {
            cash_ok = false;
            cash_detail = format!(
                "Summary paid totals ({}/{}/{}/total={}) diverge from deposit traces ({}/{}/{}/total={:?}).",
                s.total_paid_fees_cents,
                s.total_paid_interest_cents,
                s.total_paid_principal_cents,
                s.total_paid_cents,
                sum_trace_fees,
                sum_trace_int,
                sum_trace_prin,
                sum_total_paid
            );
        } else if sum_trace_held != s.held_early_payments_cents {
            cash_ok = false;
            cash_detail = format!(
                "Held early payments mismatch: traces={}¢ != summary={}¢.",
                sum_trace_held, s.held_early_payments_cents
            );
        } else {
            // #148: Loan-level unallocated overpayment conservation (exact whenever no standalone ad-hoc overflow occurred).
            let prepaid_overpay_credit = (s.unearned_interest_paid_cents - s.remaining_principal_cents).max(0);
            let exp_overpay = sum_trace_excess.checked_add(prepaid_overpay_credit);
            if !has_adhoc_refund_in_traces && exp_overpay != Some(s.unallocated_overpayment_cents) {
                cash_ok = false;
                cash_detail = format!(
                    "Unallocated overpayment mismatch: traces excess ({}¢) + prepaid credit ({}¢) = {:?} != summary.unallocatedOverpaymentCents ({}¢).",
                    sum_trace_excess, prepaid_overpay_credit, exp_overpay, s.unallocated_overpayment_cents
                );
            } else if !report.highlights.is_canceled {
                // #160: Independent input-vs-totals penny conservation law:
                // payments received - money sent back == fees + interest + principal paid + held early + unallocated overpayment.
                let snap_ymd_cash = Ymd::parse(&input.snapshot_date);
                let as_known_cash = input
                    .as_known_on_date
                    .as_deref()
                    .filter(|st| !st.trim().is_empty())
                    .and_then(Ymd::parse);
                let is_known_cash = |ed: &Option<String>| -> bool {
                    match (as_known_cash, ed.as_deref().filter(|st| !st.trim().is_empty())) {
                        (Some(cutoff), Some(st)) => Ymd::parse(st).is_some_and(|d| d <= cutoff),
                        _ => true,
                    }
                };
                if let Some(sd) = snap_ymd_cash {
                    let mut input_received = 0i64;
                    let mut input_refunded = 0i64;
                    let mut events: Vec<(Ymd, i64)> = Vec::new();
                    let mut has_any_adhoc = false;
                    let mut input_sum_ok = true;
                    for dep in &input.deposits {
                        if !dep.active || !is_known_cash(&dep.entered_date) {
                            continue;
                        }
                        let Some(eff) = Ymd::parse(&dep.effective_date) else {
                            continue;
                        };
                        if eff > sd {
                            continue;
                        }
                        let returned = dep.returned_date.as_deref().is_some_and(|rs| {
                            is_known_cash(&dep.return_entered_date)
                                && Ymd::parse(rs).is_some_and(|rd| rd <= sd)
                        });
                        if returned {
                            continue;
                        }
                        if dep.is_adhoc_refund {
                            has_any_adhoc = true;
                            match input_refunded.checked_add(dep.amount_cents) {
                                Some(v) => input_refunded = v,
                                None => { input_sum_ok = false; break; }
                            }
                            events.push((eff, -dep.amount_cents));
                        } else {
                            match input_received.checked_add(dep.amount_cents) {
                                Some(v) => input_received = v,
                                None => { input_sum_ok = false; break; }
                            }
                            events.push((eff, dep.amount_cents));
                            for rf in &dep.refunds {
                                if !is_known_cash(&rf.entered_date) {
                                    continue;
                                }
                                if let Some(re) = Ymd::parse(&rf.effective_date) {
                                    if re <= sd {
                                        match input_refunded.checked_add(rf.amount_cents) {
                                            Some(v) => input_refunded = v,
                                            None => { input_sum_ok = false; break; }
                                        }
                                        events.push((re, -rf.amount_cents));
                                    }
                                }
                            }
                            if !input_sum_ok {
                                break;
                            }
                        }
                    }
                    if input_sum_ok {
                        let mut adhoc_covered = true;
                        if has_any_adhoc {
                            if input.opening.is_some() {
                                adhoc_covered = false;
                            } else {
                                events.sort_by_key(|&(d, amt)| (d, if amt >= 0 { 0 } else { 1 }));
                                let mut cum = 0i64;
                                for &(_, delta) in &events {
                                    cum = cum.saturating_add(delta);
                                    if cum < 0 {
                                        adhoc_covered = false;
                                        break;
                                    }
                                }
                            }
                        }
                        if !has_adhoc_refund_in_traces || adhoc_covered {
                            let expected_net = input_received.checked_sub(input_refunded);
                            let reported_net = s
                                .total_paid_cents
                                .checked_add(s.held_early_payments_cents)
                                .and_then(|v| {
                                    v.checked_add(
                                        s.unallocated_overpayment_cents - prepaid_overpay_credit,
                                    )
                                });
                            if expected_net != reported_net {
                                cash_ok = false;
                                cash_detail = format!(
                                    "Input cash conservation failed: received ({}¢) - refunded ({}¢) = {:?} != paid ({}¢) + held ({}¢) + overpay ({}¢) - prepaidCredit ({}¢) = {:?}.",
                                    input_received,
                                    input_refunded,
                                    expected_net,
                                    s.total_paid_cents,
                                    s.held_early_payments_cents,
                                    s.unallocated_overpayment_cents,
                                    prepaid_overpay_credit,
                                    reported_net
                                );
                            } else if s.total_refunded_cents != input_refunded {
                                cash_ok = false;
                                cash_detail = format!(
                                    "Refund total mismatch: input refunded {}¢ != summary.totalRefundedCents {}¢.",
                                    input_refunded, s.total_refunded_cents
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    invariants.push(FormalInvariantCheck {
        id: "INV_CASH_CONSERVATION".into(),
        law: "allocated_fees + allocated_interest + allocated_principal + unallocated_excess == net_cash".into(),
        passed: cash_ok,
        verifier: "rust-core-runtime".into(),
        detail: if cash_ok {
            format!(
                "Verified exact penny conservation across {} deposit trace(s) and summary totals.",
                report.deposit_traces.len()
            )
        } else {
            cash_detail
        },
    });

    invariants.push(FormalInvariantCheck {
        id: "INV_NO_SILENT_NEG_AMORT".into(),
        law: "loan_principal_after <= loan_principal_before for every applied cash deposit".into(),
        passed: non_neg_amort_ok,
        verifier: "rust-core-runtime".into(),
        detail: if non_neg_amort_ok {
            "No applied payment increased borrower principal balance.".into()
        } else {
            "Detected unexpected principal growth after payment application.".into()
        },
    });

    // 3. Independent Payoff & Accrued-Interest Reconciliation Invariant (`INV_PAYOFF_CONSERVATION`)
    //    Also runs the independent day-by-day accrual sanity check (#145 Nice-to-have #5) while strictly
    //    keeping `cert.invariants.len() == 7`.
    let (mut payoff_ok, mut payoff_detail) = verify_payoff_invariant(input, report, &mut skipped_checks);
    if payoff_ok {
        let (daily_ok, daily_detail) = verify_daily_accrual_sanity(input, report);
        if !daily_ok {
            payoff_ok = false;
            payoff_detail = daily_detail;
        }
    }
    if payoff_ok {
        let (mf_ok, mf_detail) = verify_modify_frequency_monotonicity(input, report);
        if !mf_ok {
            payoff_ok = false;
            payoff_detail = mf_detail;
        }
    }
    invariants.push(FormalInvariantCheck {
        id: "INV_PAYOFF_CONSERVATION".into(),
        law: "payoff_quote == remaining_principal + unpaid_accrued_interest + unpaid_fees (independently reconciled)".into(),
        passed: payoff_ok,
        verifier: "rust-core-runtime".into(),
        detail: payoff_detail,
    });

    // 4. Schedule Principal & TILA Disclosure Conservation
    let onboarding_unpaid_skip = input
        .opening
        .as_ref()
        .map(|o| o.unpaid_bills.len())
        .unwrap_or(0);
    let base_sched_prin = input
        .opening
        .as_ref()
        .map(|o| {
            o.scheduled_principal_cents.unwrap_or_else(|| {
                let past_due_prin: i64 = o
                    .unpaid_bills
                    .iter()
                    .map(|b| match (b.remaining_principal_cents, b.remaining_interest_cents) {
                        (Some(rp), _) => rp,
                        (None, Some(ri)) => (b.remaining_cents - ri).max(0),
                        (None, None) => b.remaining_cents,
                    })
                    .fold(0i64, i64::saturating_add);
                (o.principal_cents - past_due_prin).max(0)
            })
        })
        .unwrap_or(input.principal_cents);
    let opening_post_maturity = input
        .opening
        .as_ref()
        .is_some_and(|o| o.payments_left == 0);
    let mut sched_prin_sum = 0i64;
    let mut mod_sum = 0i64;
    let mut sched_ok = !report.bills.is_empty() || opening_post_maturity;
    let mut sched_detail = String::new();
    for (idx, b) in report.bills.iter().enumerate() {
        if idx < onboarding_unpaid_skip {
            continue;
        }
        match sched_prin_sum.checked_add(b.scheduled_principal_cents) {
            Some(v) => sched_prin_sum = v,
            None => {
                sched_ok = false;
                sched_detail = "Overflow summing scheduled principal.".into();
                break;
            }
        }
        match mod_sum.checked_add(b.balance_mod_cents) {
            Some(v) => mod_sum = v,
            None => {
                sched_ok = false;
                sched_detail = "Overflow summing balance modifications.".into();
                break;
            }
        }
    }
    if sched_ok {
        let expected_prin = base_sched_prin
            .checked_add(mod_sum)
            .map(|v| v.max(0));
        let final_closing = report.bills.last().map(|b| b.closing_balance_cents);
        let tila_fee_ok = if !report.tila.payment_schedule.is_empty() {
            let has_contract_fc_fee = input.per_term_fees.iter().any(|f| {
                let is_late = f.kind == Some(crate::servicing::DatedFeeKind::Late)
                    || (f.kind.is_none() && f.label.to_ascii_lowercase().contains("late"));
                f.fee_cents > 0 && f.finance_charge.unwrap_or(!is_late)
            });
            let tila_fees_sum: i64 = report
                .tila
                .payment_schedule
                .iter()
                .map(|r| r.fees_cents)
                .fold(0i64, i64::saturating_add);
            !has_contract_fc_fee || tila_fees_sum > 0
        } else {
            true
        };
        let tila_apr_ok = verify_tila_appendix_j(input, report);
        let tila_ok = tila_fee_ok
            && tila_apr_ok
            && report.tila.annual_percentage_rate_pct.is_finite()
            && report.tila.annual_percentage_rate_pct >= 0.0
            && (report.tila.total_of_payments_cents < report.tila.amount_financed_cents
                || report
                    .tila
                    .amount_financed_cents
                    .checked_add(report.tila.finance_charge_cents)
                    == Some(report.tila.total_of_payments_cents));
        let amort_has_int_credit = input.billing_model == BillingModel::Amortized
            && (input.changes.iter().any(|c| matches!(c, ServicingChange::Forgive { .. }))
                || input.interest_adjustments.iter().any(|a| a.amount_cents < 0)
                || input.opening.as_ref().is_some_and(|o| o.unpaid_interest_cents < 0));
        let has_live_recalc = !input.rate_overrides.is_empty()
            || input.changes.iter().any(|c| {
                matches!(
                    c,
                    ServicingChange::Term {
                        payment: crate::servicing::TermChangePaymentRule::Recalculate,
                        ..
                    } | ServicingChange::Rate {
                        payment: crate::servicing::RateChangePaymentRule::Recalculate
                            | crate::servicing::RateChangePaymentRule::ReduceByInterestSaved,
                        ..
                    } | ServicingChange::Modify { .. }
                        | ServicingChange::Frequency { .. }
                        | ServicingChange::SetAside { .. }
                        | ServicingChange::AddToPrincipal { .. }
                        | ServicingChange::ReAge { .. }
                )
            })
            || input.recalculate_after_interest_only
            || input.opening.as_ref().is_some_and(|o| o.set_aside_cents > 0);
        let has_extra_or_forgive = input.deposits.iter().any(|d| {
            d.apply_to.iter().any(|b| b == "PRINCIPAL")
                || d.excess_to.is_some()
                || d.amount_cents > s.regular_payment_cents
        }) || input.convert_excess_to_principal
            || input.changes.iter().any(|c| matches!(c, ServicingChange::Forgive { .. }))
            || !input.interest_adjustments.is_empty();
        let snap_ymd_sched = Ymd::parse(&input.snapshot_date);
        let has_dsi_or_mob_timing_shift = input.billing_model != BillingModel::Amortized
            && (!input.deposits.is_empty()
                || report.summary.total_past_due_cents > 0
                || input.opening.is_some()
                || report.bills.iter().any(|b| {
                    b.remaining_due_cents > 0
                        && snap_ymd_sched.is_some_and(|sd| {
                            Ymd::parse(&b.due_date).is_some_and(|d| d < sd)
                        })
                }));
        let prin_sum_ok = if opening_post_maturity
            || has_live_recalc
            || has_dsi_or_mob_timing_shift
        {
            true
        } else if amort_has_int_credit {
            expected_prin.is_some_and(|ep| sched_prin_sum >= ep || has_extra_or_forgive)
        } else if has_extra_or_forgive {
            expected_prin.is_some_and(|ep| sched_prin_sum <= ep)
        } else {
            expected_prin == Some(sched_prin_sum)
        };
        let closing_ok = opening_post_maturity || final_closing == Some(0);
        // Issue #108, #105, #107: Behavioral open-bills closure check — paying every open bill as listed
        // (past-due/current on snapshotDate, future on dueDate) must close the loan at $0.00 owed and $0.00 extra.
        let mut open_bills_close_ok = true;
        let mut open_bills_replay_ran = false;
        let mut open_bills_detail = String::new();
        let snap_ymd = Ymd::parse(&input.snapshot_date);
        let as_known_ymd = input
            .as_known_on_date
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .and_then(Ymd::parse);
        let is_known_for_close = |ed: &Option<String>| -> bool {
            match (as_known_ymd, ed.as_deref().filter(|s| !s.trim().is_empty())) {
                (Some(cutoff), Some(s)) => Ymd::parse(s).is_none_or(|d| d <= cutoff),
                _ => true,
            }
        };
        let is_canceled_now = report.highlights.is_canceled;
        let waterfall_covers_all = input.allocation_strategy != crate::servicing::AllocationStrategy::CustomOrder
            || ["FEES", "INTEREST", "PRINCIPAL"]
                .iter()
                .all(|req| input.custom_waterfall.iter().any(|w| w == req));
        let open_bills: Vec<&crate::servicing::ServicingBill> = report
            .bills
            .iter()
            .filter(|b| b.remaining_due_cents > 0)
            .collect();
        let last_open_due = open_bills
            .iter()
            .filter_map(|b| Ymd::parse(&b.due_date))
            .max();
        if let (Some(sd), Some(lod)) = (snap_ymd, last_open_due) {
            if !report.highlights.is_paid_in_full
                && !opening_post_maturity
                && !is_canceled_now
                && report.summary.payoff_quote_cents > 0
                && report.summary.held_early_payments_cents == 0
                && report.summary.written_off_small_balance_cents == 0
                && waterfall_covers_all
                && lod >= sd
            {
                let mut replay = input.clone();
                let end_d = lod.max(sd);
                replay.snapshot_date = end_d.to_iso();
                replay.as_known_on_date = None;
                replay.small_balance_cents = 0;
                replay.amounts_asked.clear();
                replay.deposits.retain(|dep| {
                    dep.active
                        && is_known_for_close(&dep.entered_date)
                        && Ymd::parse(&dep.effective_date).is_some_and(|d| d <= sd)
                });
                for dep in &mut replay.deposits {
                    if dep.returned_date.as_deref().is_some_and(|rs| {
                        Ymd::parse(rs).is_some_and(|rd| rd > sd)
                            || !is_known_for_close(&dep.return_entered_date)
                    }) {
                        dep.returned_date = None;
                    }
                    dep.refunds.retain(|rf| {
                        is_known_for_close(&rf.entered_date)
                            && Ymd::parse(&rf.effective_date).is_some_and(|d| d <= sd)
                    });
                }
                replay.fees.retain(|f| {
                    is_known_for_close(&f.entered_date)
                        && Ymd::parse(&f.effective_date).is_some_and(|d| d <= sd)
                });
                for f in &mut replay.fees {
                    if f.waived_date.as_deref().is_some_and(|ws| {
                        Ymd::parse(ws).is_some_and(|wd| wd > sd)
                            || !is_known_for_close(&f.waive_entered_date)
                    }) {
                        f.waived_date = None;
                    }
                }
                replay.interest_adjustments.retain(|a| {
                    is_known_for_close(&a.entered_date)
                        && Ymd::parse(&a.effective_date).is_some_and(|d| d <= sd)
                });
                replay.balance_modifications.retain(|bm| {
                    is_known_for_close(&bm.entered_date)
                        && Ymd::parse(&bm.effective_date).is_some_and(|d| d <= sd)
                });
                replay.rate_overrides.retain(|ro| {
                    is_known_for_close(&ro.entered_date)
                });
                replay.changes.retain(|c| {
                    match c {
                        ServicingChange::Rate { entered_date, .. }
                        | ServicingChange::AccrualSuspend { entered_date, .. }
                        | ServicingChange::AccrualResume { entered_date, .. } => {
                            is_known_for_close(entered_date)
                        }
                        ServicingChange::Skip { effective_date, entered_date, .. }
                        | ServicingChange::DueDate { effective_date, entered_date, .. }
                        | ServicingChange::Term { effective_date, entered_date, .. }
                        | ServicingChange::Payment { effective_date, entered_date, .. }
                        | ServicingChange::Forgive { effective_date, entered_date, .. }
                        | ServicingChange::Cancel { effective_date, entered_date, .. }
                        | ServicingChange::ReAge { effective_date, entered_date, .. }
                        | ServicingChange::AddToPrincipal { effective_date, entered_date, .. }
                        | ServicingChange::SetAside { effective_date, entered_date, .. }
                        | ServicingChange::Modify { effective_date, entered_date, .. }
                        | ServicingChange::Frequency { effective_date, entered_date, .. } => {
                            is_known_for_close(entered_date)
                                && Ymd::parse(effective_date).is_some_and(|d| d <= sd)
                        }
                    }
                });
                open_bills_replay_ran = true;
                let synthetic_start = replay.deposits.len();
                for b in &open_bills {
                    let pay_d = Ymd::parse(&b.due_date)
                        .map(|d| if d < sd { sd } else { d })
                        .unwrap_or(sd);
                    replay.deposits.push(crate::servicing::ServicingDeposit {
                        id: format!("__CERT_OPEN_CLOSE_{}", b.bill_no),
                        effective_date: pay_d.to_iso(),
                        amount_cents: b.remaining_due_cents,
                        active: true,
                        ..Default::default()
                    });
                }
                let has_modify_on_sd = replay.changes.iter().any(|c| {
                    matches!(
                        c,
                        crate::servicing::ServicingChange::Modify { effective_date, .. }
                            if Ymd::parse(effective_date) == Some(sd)
                    )
                });
                let has_past_due_open = open_bills
                    .iter()
                    .any(|b| Ymd::parse(&b.due_date).is_some_and(|d| d < sd));
                let post_snap_start = if has_modify_on_sd && has_past_due_open {
                    Some(synthetic_start)
                } else {
                    None
                };
                match crate::servicing::evaluate_servicing_loan_post_snapshot_replay(
                    &replay,
                    post_snap_start,
                ) {
                    Ok(end_rep) => {
                        let extra_overpay = end_rep
                            .summary
                            .unallocated_overpayment_cents
                            .saturating_sub(report.summary.unallocated_overpayment_cents);
                        if end_rep.summary.payoff_quote_cents != 0 || extra_overpay != 0 {
                            open_bills_close_ok = false;
                            open_bills_detail = format!(
                                "Open bills paid as listed leave payoff={}¢ and extra overpayment={}¢ on {}.",
                                end_rep.summary.payoff_quote_cents,
                                extra_overpay,
                                end_d
                            );
                        }
                    }
                    Err(e) => {
                        open_bills_close_ok = false;
                        open_bills_detail = format!("Open-bills closure replay error: {}", e);
                    }
                }
            } else if !report.highlights.is_paid_in_full && !open_bills.is_empty() {
                let reason = if opening_post_maturity {
                    "opening_post_maturity"
                } else if is_canceled_now {
                    "canceled"
                } else if report.summary.payoff_quote_cents <= 0 {
                    "zero_payoff_quote"
                } else if report.summary.held_early_payments_cents != 0 {
                    "held_early_payments"
                } else if report.summary.written_off_small_balance_cents != 0 {
                    "small_balance_writeoff"
                } else if !waterfall_covers_all {
                    "partial_waterfall"
                } else {
                    "last_open_due_before_snapshot"
                };
                skipped_checks.push(format!(
                    "INV_SCHEDULE_CONSERVATION:open_bills_closure_replay({})",
                    reason
                ));
            }
        } else if !report.highlights.is_paid_in_full && !open_bills.is_empty() {
            skipped_checks.push("INV_SCHEDULE_CONSERVATION:open_bills_closure_replay(missing_dates)".into());
        }
        let clean_origination_no_overprin = input.deposits.is_empty()
            && input.opening.is_none()
            && input.fees.is_empty()
            && !has_live_recalc
            && !has_extra_or_forgive
            && !amort_has_int_credit
            && !opening_post_maturity
            && !report.highlights.is_paid_in_full
            && !report.highlights.is_canceled
            && report.summary.total_past_due_cents == 0
            && input.small_balance_cents == 0
            && input.interest_only_periods == 0
            && input.balloon_payment_cents.is_none()
            && input.contract_payment_cents.is_none()
            && input.skipped_periods.is_empty();
        let over_prin_on_clean = clean_origination_no_overprin
            && expected_prin.is_some_and(|ep| sched_prin_sum > ep);
        let exact_amort_clean_fail = clean_origination_no_overprin
            && input.billing_model == BillingModel::Amortized
            && input.allocation_strategy != crate::servicing::AllocationStrategy::CustomOrder
            && !prin_sum_ok;
        if over_prin_on_clean
            || exact_amort_clean_fail
            || !(prin_sum_ok || open_bills_replay_ran)
            || !closing_ok
            || !tila_ok
            || !open_bills_close_ok
        {
            sched_ok = false;
            if !open_bills_close_ok {
                sched_detail = open_bills_detail;
            } else {
                sched_detail = format!(
                    "Schedule/TILA mismatch: sum(scheduledPrincipal)={} vs expected {:?}, finalClosing={:?}, tilaOk={}.",
                    sched_prin_sum, expected_prin, final_closing, tila_ok
                );
            }
        } else {
            sched_detail = format!(
                "Scheduled principal ({}¢) amortizes cleanly to 0¢ across {} bills; TILA disclosure balanced; open bills close at 0¢.",
                sched_prin_sum,
                report.bills.len()
            );
        }
    } else if sched_detail.is_empty() {
        sched_detail = "Loan report contains zero scheduled bills.".into();
    }
    invariants.push(FormalInvariantCheck {
        id: "INV_SCHEDULE_CONSERVATION".into(),
        law: "sum(scheduled_principal) == effective_principal && final_closing_balance == 0 && TILA balanced".into(),
        passed: sched_ok,
        verifier: "rust-core-runtime".into(),
        detail: sched_detail,
    });

    // 5. Rational rounding bound invariant across all 12 modes at current loan rate
    let rate_m = resolve_rate_millionths(input.annual_rate_bps, input.annual_rate_pct)
        .unwrap_or(input.annual_rate_bps.saturating_mul(100));
    let probe_num = (input.principal_cents as i128) * (rate_m as i128);
    let probe_den = 12_000_000i128;
    let floor_v = round_rational(probe_num, probe_den, RoundingMode::RoundFloor);
    let ceil_v = round_rational(probe_num, probe_den, RoundingMode::RoundCeil);
    let rounding_ok = (ceil_v - floor_v) <= 1
        && RoundingMode::ALL.iter().all(|&m| {
            let r = round_rational(probe_num, probe_den, m);
            r >= floor_v && r <= ceil_v
        });
    invariants.push(FormalInvariantCheck {
        id: "INV_ROUNDING_12_MODE_BOUND".into(),
        law: "forall mode in RoundingMode::ALL: floor(q) <= round(q, mode) <= ceil(q) && ceil(q) - floor(q) <= 1".into(),
        passed: rounding_ok,
        verifier: "rust-core-runtime".into(),
        detail: format!(
            "All 12 rounding modes bounded within [{}, {}]¢ for rate {} millionths on principal {}¢.",
            floor_v, ceil_v, rate_m, input.principal_cents
        ),
    });

    // 6. Calendar day-count law check:
    if input.convention == DayCountConvention::Thirty360Us {
        let mut us_ok = true;
        let d_feb27 = Ymd::new(2025, 2, 27).unwrap();
        let d_feb28 = Ymd::new(2025, 2, 28).unwrap();
        let d_mar01 = Ymd::new(2025, 3, 1).unwrap();
        let d_jan01 = Ymd::new(2025, 1, 1).unwrap();
        let d_jan15 = Ymd::new(2025, 1, 15).unwrap();
        let d_jan25 = Ymd::new(2025, 1, 25).unwrap();

        let eom_spec_ok =
            days_between_convention(d_feb27, d_feb28, DayCountConvention::Thirty360Us) == 1
                && days_between_convention(d_feb28, d_mar01, DayCountConvention::Thirty360Us) == 1
                && days_between_convention(d_feb27, d_mar01, DayCountConvention::Thirty360Us) == 4;
        let non_eom_ok =
            days_between_convention(d_jan01, d_jan15, DayCountConvention::Thirty360Us)
                + days_between_convention(d_jan15, d_jan25, DayCountConvention::Thirty360Us)
                == days_between_convention(d_jan01, d_jan25, DayCountConvention::Thirty360Us);
        let spans_nonneg = report.bills.iter().all(|b| {
            if let (Some(ps), Some(due)) = (Ymd::parse(&b.period_start), Ymd::parse(&b.due_date)) {
                days_between_convention(ps, due, DayCountConvention::Thirty360Us) >= 0
            } else {
                false
            }
        });
        // #166: Verify anchored 30U/360 additivity across the 31st for both non-EOM and EOM anchors,
        // and verify every THIRTY_360_US accrual line reports the exact anchored day count actually billed.
        let d_may15 = Ymd::new(2026, 5, 15).unwrap();
        let d_may30 = Ymd::new(2026, 5, 30).unwrap();
        let d_may31 = Ymd::new(2026, 5, 31).unwrap();
        let d_jun10 = Ymd::new(2026, 6, 10).unwrap();
        let anchored_31st_ok =
            days_30u_360_anchored(d_may15, d_may31, 15) == 16
                && days_30u_360_anchored(d_may31, d_jun10, 15) == 9
                && days_30u_360_anchored(d_may15, d_jun10, 15) == 25
                && days_30u_360_anchored(d_may30, d_may31, 30) == 0
                && days_30u_360_anchored(d_may31, d_jun10, 30) == 10
                && days_30u_360_anchored(d_may30, d_jun10, 30) == 10;
        let line_days_ok = match (
            Ymd::parse(&input.start_date),
            input.opening.as_ref().and_then(|o| Ymd::parse(&o.as_of)),
        ) {
            (Some(s_d), op_as_of_opt) => {
                let sched_start = op_as_of_opt.unwrap_or(s_d);
                let use_anc = matches!(
                    input.payment_frequency,
                    crate::servicing::PaymentFrequency::Monthly
                        | crate::servicing::PaymentFrequency::SemiMonthly
                );
                let enc = |clamp_31: bool, feb: u8| {
                    if !use_anc {
                        encode_us30_anchor(0, s_d.day >= 30)
                    } else {
                        encode_us30_anchor(feb, clamp_31)
                    }
                };
                let onboarding_n = input.opening.as_ref().map_or(0, |o| o.unpaid_bills.len());
                let due_dates: Vec<Ymd> = report
                    .bills
                    .iter()
                    .filter_map(|b| Ymd::parse(&b.due_date))
                    .collect();
                let p1_due = due_dates.get(onboarding_n).copied();
                let p1_clamp_31st = |feb: u8| -> bool {
                    match input.opening.as_ref() {
                        None => us30_period_clamps_31st(s_d, p1_due, feb),
                        Some(o) => match o.current_period_start.as_deref().and_then(Ymd::parse) {
                            Some(ps) => us30_period_clamps_31st(ps, p1_due, feb),
                            None => feb >= 30,
                        },
                    }
                };
                let mut due_move_anc: std::collections::HashMap<Ymd, u8> = std::collections::HashMap::new();
                if let Some(snap_d) = Ymd::parse(&input.snapshot_date) {
                    for ch in &input.changes {
                        if let ServicingChange::DueDate {
                            effective_date,
                            due_date,
                            new_due_date,
                            due_day,
                            ..
                        } = ch
                        {
                            if let (Some(ed), Some(td), Some(nd)) = (
                                Ymd::parse(effective_date),
                                Ymd::parse(due_date),
                                Ymd::parse(new_due_date),
                            ) {
                                if ed <= snap_d && td >= ed {
                                    due_move_anc.insert(nd, due_day.unwrap_or(nd.day));
                                }
                            }
                        }
                    }
                }
                let (first_a, sub_a) = if let Some(op) = &input.opening {
                    let sub_dd = op
                        .due_day
                        .or_else(|| Ymd::parse(&op.next_due_date).map(|d| d.day))
                        .unwrap_or(s_d.day);
                    (op.current_period_anchor_day.unwrap_or(sub_dd), sub_dd)
                } else if let Some(dd) = input.due_day {
                    (dd, dd)
                } else if let Some(fd) = input.first_due_date.as_deref().and_then(Ymd::parse) {
                    (fd.day, fd.day)
                } else {
                    (s_d.day, s_d.day)
                };
                let (p_ancs, post_a) =
                    period_due_days(input, &due_dates, onboarding_n, first_a, sub_a, &due_move_anc);
                let mut sched: Vec<(Ymd, u8)> = Vec::new();
                let init_a = p_ancs.get(onboarding_n).copied().unwrap_or(first_a);
                let sched_origin = input
                    .opening
                    .as_ref()
                    .and_then(|o| o.current_period_start.as_deref().and_then(Ymd::parse))
                    .map_or(sched_start, |ps| ps.min(sched_start));
                let first_period_uses_anc = !use_anc
                    && input
                        .opening
                        .as_ref()
                        .and_then(|o| o.current_period_payment_frequency)
                        .is_some_and(|pf| {
                            matches!(
                                pf,
                                crate::servicing::PaymentFrequency::Monthly
                                    | crate::servicing::PaymentFrequency::SemiMonthly
                            )
                        });
                if use_anc {
                    let mut prev_c = enc(p1_clamp_31st(init_a), init_a);
                    sched.push((sched_origin, prev_c));
                    for k in (onboarding_n + 1)..due_dates.len() {
                        let clamp = us30_period_clamps_31st(due_dates[k - 1], Some(due_dates[k]), p_ancs[k]);
                        let ck = enc(clamp, p_ancs[k]);
                        if ck != prev_c {
                            sched.push((due_dates[k - 1], ck));
                            prev_c = ck;
                        }
                    }
                    if let Some(&last_dd) = due_dates.last() {
                        let post_c = enc(post_a >= 30, post_a);
                        if post_c != prev_c {
                            sched.push((last_dd, post_c));
                        }
                    }
                } else if first_period_uses_anc {
                    let p1_c = encode_us30_anchor(init_a, p1_clamp_31st(init_a));
                    sched.push((sched_origin, p1_c));
                    if let Some(&first_dd) = due_dates.get(onboarding_n) {
                        let post_c = encode_us30_anchor(0, post_a >= 30);
                        if post_c != p1_c {
                            sched.push((first_dd, post_c));
                        }
                    }
                } else {
                    sched.push((sched_origin, encode_us30_anchor(0, init_a >= 30)));
                }
                let def_anc = sched.first().map(|&(_, c)| c);
                let skip_line_days = input.changes.iter().any(|c| {
                    matches!(
                        c,
                        ServicingChange::Modify { .. } | ServicingChange::Frequency { .. }
                    )
                });
                skip_line_days
                    || report.accrual_lines.iter().all(|l| {
                        if l.convention != DayCountConvention::Thirty360Us {
                            return true;
                        }
                        if let (Some(fd), Some(td)) = (Ymd::parse(&l.from_date), Ymd::parse(&l.to_date)) {
                            if td < fd {
                                return true;
                            }
                            l.days == days_across_anchors(fd, td, DayCountConvention::Thirty360Us, def_anc, &sched)
                        } else {
                            true
                        }
                    })
            }
            _ => true,
        };
        let us_detail = if !eom_spec_ok || !non_eom_ok || !spans_nonneg || !anchored_31st_ok || !line_days_ok {
            us_ok = false;
            format!(
                "30/360 (SIA) with Feb EOM check failed: eom_spec_ok={}, non_eom_ok={}, spans_nonneg={}, anchored_31st_ok={}, line_days_ok={}.",
                eom_spec_ok, non_eom_ok, spans_nonneg, anchored_31st_ok, line_days_ok
            )
        } else {
            format!(
                "Verified 30/360 (SIA) with Feb EOM non-negativity across {} bill spans, anchored 31st additivity, accrual-line days parity, and Feb-EOM rule.",
                report.bills.len()
            )
        };
        invariants.push(FormalInvariantCheck {
            id: "INV_CALENDAR_ISDA_30U360".into(),
            law: "30/360 (SIA) with Feb EOM non-negativity, non-EOM additivity, and Feb-EOM rule (strict additivity N/A)".into(),
            passed: us_ok,
            verifier: "rust-core-runtime".into(),
            detail: us_detail,
        });
    } else if input.convention == DayCountConvention::ActualActualIcma {
        let anchor_day = report
            .bills
            .iter()
            .take(4)
            .filter_map(|b| Ymd::parse(&b.due_date).map(|d| d.day))
            .max()
            .unwrap_or(15);
        let ppy = input.payment_frequency.periods_per_year_u32();
        let mut icma_ok = true;
        let mut icma_detail = String::new();
        let mut probes: Vec<(Ymd, Ymd, Ymd)> = vec![
            (Ymd::new(2025, 2, 15).unwrap(), Ymd::new(2025, 2, 28).unwrap(), Ymd::new(2025, 3, 15).unwrap()),
            (Ymd::new(2024, 2, 15).unwrap(), Ymd::new(2024, 2, 29).unwrap(), Ymd::new(2024, 3, 15).unwrap()),
            (Ymd::new(2025, 3, 15).unwrap(), Ymd::new(2025, 4, 1).unwrap(), Ymd::new(2025, 4, 15).unwrap()),
        ];
        for bill in &report.bills {
            if let (Some(ps), Some(due)) = (Ymd::parse(&bill.period_start), Ymd::parse(&bill.due_date)) {
                let span = ps.days_between(due);
                if span >= 2 {
                    if let Some(mid) = ps
                        .to_epoch_days()
                        .checked_add(span / 2)
                        .and_then(Ymd::try_from_epoch_days)
                    {
                        probes.push((ps, mid, due));
                    }
                }
            }
        }
        for &(a, b, c) in &probes {
            let (n1, den1) = year_fraction_icma(a, b, anchor_day, ppy);
            let (n2, den2) = year_fraction_icma(b, c, anchor_day, ppy);
            let (n3, den3) = year_fraction_icma(a, c, anchor_day, ppy);
            let frac_ok = n1
                .checked_mul(den2)
                .and_then(|x| n2.checked_mul(den1).and_then(|y| x.checked_add(y)))
                .and_then(|sum| sum.checked_mul(den3))
                .zip(n3.checked_mul(den1).and_then(|v| v.checked_mul(den2)))
                .is_some_and(|(lhs, rhs)| lhs == rhs);
            if !frac_ok {
                icma_ok = false;
                icma_detail = format!(
                    "ICMA year-fraction additivity failed on {} -> {} -> {} (anchor day {}).",
                    a, b, c, anchor_day
                );
                break;
            }
        }
        if icma_ok {
            if ppy == 52 || ppy == 26 {
                let d0 = Ymd::new(2025, 1, 1).unwrap();
                let cal = year_fraction_icma(d0, d0.add_days(364), anchor_day, ppy);
                if cal != (1, 1) {
                    icma_ok = false;
                    icma_detail = format!(
                        "ICMA unit-year calibration failed for {} periods/yr: 364 days gave {}/{}, expected 1/1.",
                        ppy, cal.0, cal.1
                    );
                }
            } else {
                let anc = anchor_day.clamp(1, 31);
                let common_s = Ymd::new(2025, 1, anc).unwrap();
                let common_e = Ymd::new(2026, 1, anc).unwrap();
                let leap_s = Ymd::new(2024, 1, anc).unwrap();
                let leap_e = Ymd::new(2025, 1, anc).unwrap();
                let common_cal = year_fraction_icma(common_s, common_e, anc, ppy);
                let leap_cal = year_fraction_icma(leap_s, leap_e, anc, ppy);
                if common_cal != (1, 1) || leap_cal != (1, 1) {
                    icma_ok = false;
                    icma_detail = format!(
                        "ICMA unit-year calibration failed (anchor day {}, {} periods/yr): common={}/{}, leap-crossing={}/{}, expected 1/1.",
                        anc, ppy, common_cal.0, common_cal.1, leap_cal.0, leap_cal.1
                    );
                }
            }
        }
        if icma_ok {
            icma_detail = format!(
                "Verified Actual/Actual ICMA anchored year-fraction additivity and unit-year calibration across {} probes (anchor day {}, {} periods/yr).",
                probes.len(),
                anchor_day,
                ppy
            );
        }
        invariants.push(FormalInvariantCheck {
            id: "INV_CALENDAR_ADDITIVITY".into(),
            law: "yf_icma(a, b, anchor) + yf_icma(b, c, anchor) == yf_icma(a, c, anchor)".into(),
            passed: icma_ok,
            verifier: "rust-core-runtime".into(),
            detail: icma_detail,
        });
    } else {
        let mut add_detail = String::new();
        let add_ok = if let Some(d0) = Ymd::parse(&input.start_date) {
            let mut probes: Vec<(Ymd, Ymd, Ymd)> = vec![
                (Ymd::new(2025, 2, 27).unwrap(), Ymd::new(2025, 2, 28).unwrap(), Ymd::new(2025, 3, 1).unwrap()),
                (Ymd::new(2024, 2, 28).unwrap(), Ymd::new(2024, 2, 29).unwrap(), Ymd::new(2024, 3, 1).unwrap()),
                (Ymd::new(2025, 1, 29).unwrap(), Ymd::new(2025, 1, 30).unwrap(), Ymd::new(2025, 1, 31).unwrap()),
                (Ymd::new(2024, 12, 30).unwrap(), Ymd::new(2024, 12, 31).unwrap(), Ymd::new(2025, 1, 1).unwrap()),
            ];
            for &(o1, o2) in &[(1i64, 2i64), (15i64, 31i64)] {
                if let (Some(b), Some(c)) = (
                    d0.to_epoch_days().checked_add(o1).and_then(Ymd::try_from_epoch_days),
                    d0.to_epoch_days().checked_add(o2).and_then(Ymd::try_from_epoch_days),
                ) {
                    if (0..=9999).contains(&b.year) && (0..=9999).contains(&c.year) {
                        probes.push((d0, b, c));
                    }
                }
            }
            for bill in &report.bills {
                if let (Some(ps), Some(due)) = (Ymd::parse(&bill.period_start), Ymd::parse(&bill.due_date)) {
                    let span = ps.days_between(due);
                    if span >= 2 {
                        if let Some(mid) = ps
                            .to_epoch_days()
                            .checked_add(span / 2)
                            .and_then(Ymd::try_from_epoch_days)
                        {
                            probes.push((ps, mid, due));
                        }
                    }
                }
            }
            let mut ok = true;
            for &(a, b, c) in &probes {
                let d_ab = days_between_convention(a, b, input.convention);
                let d_bc = days_between_convention(b, c, input.convention);
                let d_ac = days_between_convention(a, c, input.convention);
                let (n1, den1) = year_fraction(a, b, input.convention);
                let (n2, den2) = year_fraction(b, c, input.convention);
                let (n3, den3) = year_fraction(a, c, input.convention);
                let frac_ok = n1
                    .checked_mul(den2)
                    .and_then(|x| n2.checked_mul(den1).and_then(|y| x.checked_add(y)))
                    .and_then(|sum| sum.checked_mul(den3))
                    .zip(n3.checked_mul(den1).and_then(|v| v.checked_mul(den2)))
                    .is_some_and(|(lhs, rhs)| lhs == rhs);
                if d_ab.checked_add(d_bc) != Some(d_ac) || !frac_ok {
                    ok = false;
                    add_detail = format!(
                        "Non-additive {:?} interval {} -> {} -> {}: days {} + {} != {} or year fractions diverge.",
                        input.convention, a, b, c, d_ab, d_bc, d_ac
                    );
                    break;
                }
            }
            if ok {
                add_detail = format!(
                    "Day-count and year-fraction additivity verified across {} boundary and horizon probes for {:?} starting {}.",
                    probes.len(),
                    input.convention,
                    input.start_date
                );
            }
            ok
        } else {
            add_detail = format!("Invalid startDate: {}", input.start_date);
            false
        };
        invariants.push(FormalInvariantCheck {
            id: "INV_CALENDAR_ADDITIVITY".into(),
            law: "days(a, b) + days(b, c) == days(a, c) && yf(a, b) + yf(b, c) == yf(a, c)".into(),
            passed: add_ok,
            verifier: "rust-core-runtime".into(),
            detail: add_detail,
        });
    }

    let all_ok = invariants.iter().all(|c| c.passed);
    Ok(ProofCertificateV1 {
        version: PROOF_CERTIFICATE_VERSION.into(),
        loan_id: report.loan_id.clone(),
        snapshot_date: report.snapshot_date.clone(),
        status: if all_ok { "CERTIFIED".into() } else { "INVARIANT_FAILED".into() },
        consistency_scope: "SELF_CONSISTENT_RUNTIME_INVARIANTS".into(),
        all_invariants_proved: all_ok,
        warning_count: report.warnings.len(),
        skipped_checks,
        core_version: format!("twinpencils-core {}", env!("CARGO_PKG_VERSION")),
        invariants,
        engines: vec![
            ProofEngineCapability {
                engine: "Rust Core Runtime Invariant Verifier".into(),
                tier: "TIER_1_RUNTIME_CHECKS".into(),
                status: "ACTIVE".into(),
                target: "WASM + Native ARM64/x86_64".into(),
                notes: "Executes 7 runtime self-consistency checks (accounting conservation, independent payoff/accrual reconciliation, schedule conservation, rounding bounds, and calendar laws) directly on crates/twinpencils-core outputs. Does not certify external contract compliance and does not run Kani/Verus SMT solvers at runtime.".into(),
            },
            ProofEngineCapability {
                engine: "Kani Bounded Model-Checking Harnesses".into(),
                tier: "OFFLINE_FORMAL_HARNESS".into(),
                status: "OFFLINE_MANUAL_NOT_IN_CI".into(),
                target: "crates/twinpencils-core (#[cfg(kani)])".into(),
                notes: "Bounded harnesses for rounding bounds, 30E/360 additivity, and fixed-monthly conservation; run manually via `cargo kani -p twinpencils-core` (not run in GitHub Actions CI).".into(),
            },
            ProofEngineCapability {
                engine: "Verus Deductive Reference Specs".into(),
                tier: "STANDALONE_REFERENCE_SPEC".into(),
                status: "STANDALONE_REFERENCE_NOT_IN_CI".into(),
                target: "proofs/verus/loan_invariants.rs".into(),
                notes: "Standalone Z3-backed reference specs modeling isolated waterfall and rounding formulas (not compiled against crates/twinpencils-core and not run in CI).".into(),
            },
        ],
    })
}

fn verify_payoff_invariant(
    input: &ServicingLoanInput,
    report: &ServicingEvaluationReport,
    skipped_checks: &mut Vec<String>,
) -> (bool, String) {
    let (Some(start), Some(snapshot)) =
        (Ymd::parse(&input.start_date), Ymd::parse(&input.snapshot_date))
    else {
        return (false, "Invalid startDate or snapshotDate during payoff verification.".into());
    };
    let s = &report.summary;

    // 1. Independently sum unpaid fees due as of snapshot (bill-attached + dated fee ledger)
    let mut unpaid_fees_now = 0i64;
    let is_canceled = input.changes.iter().any(|c| {
        if let ServicingChange::Cancel { effective_date, .. } = c {
            Ymd::parse(effective_date).is_some_and(|d| d <= snapshot)
        } else {
            false
        }
    });
    if !is_canceled && s.written_off_small_balance_cents == 0 {
        for b in &report.bills {
            if let Some(due) = Ymd::parse(&b.due_date) {
                if due <= snapshot {
                    let rem_fee = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                    match unpaid_fees_now.checked_add(rem_fee) {
                        Some(v) => unpaid_fees_now = v,
                        None => return (false, "Overflow summing unpaid bill fees during payoff verification.".into()),
                    }
                }
            } else {
                return (false, format!("Invalid bill dueDate {} during payoff verification.", b.due_date));
            }
        }
        for fr in &report.fee_ledger {
            match unpaid_fees_now.checked_add(fr.remaining_unpaid_cents.max(0)) {
                Some(v) => unpaid_fees_now = v,
                None => return (false, "Overflow summing dated fee ledger during payoff verification.".into()),
            }
        }
        if report.highlights.is_paid_in_full && s.payoff_quote_cents == 0 && s.unpaid_fees_cents == 0 {
            unpaid_fees_now = 0;
        }
    }

    if unpaid_fees_now != s.unpaid_fees_cents {
        return (
            false,
            format!(
                "Unpaid fees mismatch: independent {}¢ != summary.unpaidFeesCents {}¢.",
                unpaid_fees_now, s.unpaid_fees_cents
            ),
        );
    }

    // 2. Core payoff identity: payoff_quote == max(0, remaining_principal + set_aside + unpaid_accrued_interest - unearned_interest_paid) + unpaid_fees (- unused_interest_credit when open) - origination_fee_rebate (#74, #80, #96, #145 Missing #4, #150)
    let raw_p_and_i = s
        .remaining_principal_cents
        .checked_add(s.set_aside_cents)
        .and_then(|v| v.checked_add(s.accrued_interest_to_snapshot_cents))
        .and_then(|v| v.checked_sub(s.unearned_interest_paid_cents))
        .map(|v| v.max(0));
    let raw_sum = raw_p_and_i.and_then(|v| v.checked_add(s.unpaid_fees_cents));
    let pre_rebate_sum = if !report.highlights.is_paid_in_full
        && (s.remaining_principal_cents > 0 || s.set_aside_cents > 0)
        && s.unused_interest_credit_cents > 0
    {
        raw_sum.map(|v| (v - s.unused_interest_credit_cents).max(s.unpaid_fees_cents))
    } else {
        raw_sum
    };
    let expected_sum = pre_rebate_sum.map(|v| (v - s.origination_fee_rebate_cents).max(0));
    if expected_sum != Some(s.payoff_quote_cents) {
        return (
            false,
            format!(
                "Payoff identity violated: remainingPrincipal ({}) + setAside ({}) + unpaidAccruedInterest ({}) - unearnedInterest ({}) + unpaidFees ({}) - unusedCredit ({}) - origFeeRebate ({}) = {:?} != payoffQuoteCents ({}).",
                s.remaining_principal_cents,
                s.set_aside_cents,
                s.accrued_interest_to_snapshot_cents,
                s.unearned_interest_paid_cents,
                s.unpaid_fees_cents,
                s.unused_interest_credit_cents,
                s.origination_fee_rebate_cents,
                expected_sum,
                s.payoff_quote_cents
            ),
        );
    }
    // #157: An open loan can never report $0.00 pre-rebate payoff and $0.00 unpaid fees while remaining open/late!
    if !report.highlights.is_paid_in_full
        && !is_canceled
        && pre_rebate_sum == Some(0)
        && s.unpaid_fees_cents == 0
    {
        return (
            false,
            "Loan has $0.00 pre-rebate payoff and $0.00 unpaid fees yet isPaidInFull is false (open bills or days past due left active).".into(),
        );
    }
    // #145 Missing #4: Independently verify originationFeeRebateCents when enabled (both open and early-settled).
    if input.origination_fee_rebate_method != crate::servicing::OriginationFeeRebateMethod::None
        && input.origination_fee_cents > 0
    {
        let due_ys: Vec<Ymd> = report
            .bills
            .iter()
            .filter_map(|b| Ymd::parse(&b.due_date))
            .collect();
        let mat_opt = due_ys.last().copied();
        if !report.highlights.is_paid_in_full {
            let Ok(exp_reb_raw) = crate::servicing::calc_origination_fee_rebate(
                input.origination_fee_rebate_method,
                input.origination_fee_cents,
                start,
                mat_opt,
                &due_ys,
                snapshot,
                input.rounding_mode,
            ) else {
                return (false, "Overflow computing independent originationFeeRebateCents.".into());
            };
            let exp_reb = pre_rebate_sum.map_or(exp_reb_raw, |v| exp_reb_raw.min(v.max(0)));
            if exp_reb != s.origination_fee_rebate_cents {
                return (
                    false,
                    format!(
                        "originationFeeRebateCents mismatch: independent {}¢ != summary {}¢.",
                        exp_reb, s.origination_fee_rebate_cents
                    ),
                );
            }
        } else if s.origination_fee_rebate_cents > 0 {
            let po_d = report
                .highlights
                .paid_off_date
                .as_deref()
                .and_then(Ymd::parse)
                .unwrap_or(snapshot);
            let Ok(max_reb) = crate::servicing::calc_origination_fee_rebate(
                input.origination_fee_rebate_method,
                input.origination_fee_cents,
                start,
                mat_opt,
                &due_ys,
                po_d,
                input.rounding_mode,
            ) else {
                return (false, "Overflow verifying settled originationFeeRebateCents.".into());
            };
            if s.origination_fee_rebate_cents > max_reb {
                return (
                    false,
                    format!(
                        "Settled originationFeeRebateCents {}¢ exceeds statutory/contract max {}¢ on {}.",
                        s.origination_fee_rebate_cents, max_reb, po_d
                    ),
                );
            }
        }
    }

    if is_canceled {
        return if s.payoff_quote_cents == 0 && s.remaining_principal_cents == 0 && s.accrued_interest_to_snapshot_cents == 0 {
            (true, "Verified canceled loan settled to 0¢ principal, 0¢ interest, and 0¢ payoff.".into())
        } else {
            (false, "Canceled loan must have 0¢ principal, 0¢ interest, and 0¢ payoff.".into())
        };
    }

    let clamp_rate_m = |rm: i64| -> i64 {
        let mut out = rm;
        if let Some(floor) = input.rate_floor_bps {
            out = out.max(floor.saturating_mul(100));
        }
        if let Some(cap) = input.rate_cap_bps {
            out = out.min(cap.saturating_mul(100));
        }
        out.clamp(0, 10_000_000)
    };
    let Ok(raw_base_m) = resolve_rate_millionths(input.annual_rate_bps, input.annual_rate_pct) else {
        return (false, "Invalid annualRatePct during payoff verification.".into());
    };
    let base_rate_m = clamp_rate_m(raw_base_m);

    let as_known_on = match &input.as_known_on_date {
        Some(s) if !s.trim().is_empty() => Ymd::parse(s),
        _ => None,
    };
    let is_known = |entered: &Option<String>| -> bool {
        match (as_known_on, entered) {
            (Some(k), Some(e)) if !e.trim().is_empty() => Ymd::parse(e).is_some_and(|ed| ed <= k),
            _ => true,
        }
    };

    // Issue #65 & #76: Build independent two-list rate & suspension schedule and cross-check highlights.accrual_suspended!
    let Ok(rate_timeline) = build_effective_rate_timeline(input, base_rate_m, as_known_on, &clamp_rate_m) else {
        return (false, "Failed to build independent two-list rate/suspension schedule.".into());
    };
    let effective_base_rate_m = rate_timeline.base_rate_m;
    let rate_overrides_m = rate_timeline.effective_schedule.clone();

    // Independent direct check of suspension state on snapshot (never sharing engine step state, #76)
    let mut indep_susp_date: Option<(Ymd, bool)> = input
        .opening
        .as_ref()
        .filter(|o| o.accrual_suspended)
        .and_then(|o| Ymd::parse(&o.as_of))
        .map(|d| (d, true));
    let mut indep_susp_explicit = false;
    let mut has_forgive = false;
    let mut has_cap_sa_or_mod = input.opening.as_ref().is_some_and(|o| o.set_aside_cents > 0)
        || input.late_fee_rule.as_ref().is_some_and(|r| r.apply_to_loan);
    let mut parsed_changes: Vec<(Ymd, usize, &ServicingChange)> = Vec::new();
    for (idx, ch) in input.changes.iter().enumerate() {
        let (eff_s, ent) = match ch {
            ServicingChange::Skip { effective_date, entered_date, .. }
            | ServicingChange::DueDate { effective_date, entered_date, .. }
            | ServicingChange::Payment { effective_date, entered_date, .. }
            | ServicingChange::Rate { effective_date, entered_date, .. }
            | ServicingChange::Term { effective_date, entered_date, .. }
            | ServicingChange::AccrualSuspend { effective_date, entered_date, .. }
            | ServicingChange::AccrualResume { effective_date, entered_date, .. }
            | ServicingChange::Forgive { effective_date, entered_date, .. }
            | ServicingChange::ReAge { effective_date, entered_date, .. }
            | ServicingChange::Cancel { effective_date, entered_date, .. }
            | ServicingChange::AddToPrincipal { effective_date, entered_date, .. }
            | ServicingChange::SetAside { effective_date, entered_date, .. }
            | ServicingChange::Modify { effective_date, entered_date, .. }
            | ServicingChange::Frequency { effective_date, entered_date, .. } => (effective_date, entered_date),
        };
        if !is_known(ent) {
            continue;
        }
        if let Some(d) = Ymd::parse(eff_s) {
            parsed_changes.push((d, idx, ch));
        }
    }
    parsed_changes.sort_by_key(|(d, idx, _)| (*d, *idx));
    for (eff, _, ch) in &parsed_changes {
        match ch {
            ServicingChange::AccrualSuspend { .. } if *eff <= snapshot => {
                match indep_susp_date {
                    None => {
                        indep_susp_date = Some((*eff, true));
                        indep_susp_explicit = true;
                    }
                    Some((bd, _)) if !indep_susp_explicit || *eff >= bd => {
                        indep_susp_date = Some((*eff, true));
                        indep_susp_explicit = true;
                    }
                    _ => {}
                }
            }
            ServicingChange::AccrualResume { .. } if *eff <= snapshot => {
                match indep_susp_date {
                    None => {
                        indep_susp_date = Some((*eff, false));
                        indep_susp_explicit = true;
                    }
                    Some((bd, _)) if !indep_susp_explicit || *eff > bd => {
                        indep_susp_date = Some((*eff, false));
                        indep_susp_explicit = true;
                    }
                    _ => {}
                }
            }
            ServicingChange::Forgive { .. } if *eff <= snapshot => {
                has_forgive = true;
            }
            ServicingChange::AddToPrincipal { .. }
            | ServicingChange::SetAside { .. }
            | ServicingChange::Modify { .. }
            | ServicingChange::Frequency { .. }
                if *eff <= snapshot =>
            {
                has_cap_sa_or_mod = true;
            }
            _ => {}
        }
    }
    let indep_suspended_at_snapshot = indep_susp_date.map(|(_, s)| s).unwrap_or(false);
    if indep_suspended_at_snapshot != report.highlights.accrual_suspended {
        return (
            false,
            format!(
                "Accrual suspension state mismatch at snapshot: independent {} != highlights.accrualSuspended {}.",
                indep_suspended_at_snapshot, report.highlights.accrual_suspended
            ),
        );
    }

    let ppy = input.payment_frequency.periods_per_year_u32();
    let onboarding_unpaid_count = input
        .opening
        .as_ref()
        .map(|o| o.unpaid_bills.len())
        .unwrap_or(0);
    let schedule_start_common = input
        .opening
        .as_ref()
        .and_then(|o| Ymd::parse(&o.as_of))
        .unwrap_or(start);
    let bill_due_dates_all: Vec<Ymd> = match report
        .bills
        .iter()
        .map(|b| Ymd::parse(&b.due_date))
        .collect::<Option<Vec<_>>>()
    {
        Some(v) => v,
        None => return (false, "Invalid bill dueDate during payoff verification.".into()),
    };

    // Issue #73.2, #72, #78, #69 Case 7, #206: Reconstruct per-period anchor days strictly from loan terms + moves
    // (NEVER from max of the first 4 finished bill dates!).
    let (first_anchor, subsequent_opening_due_day) = if let Some(op) = &input.opening {
        let sub_dd = op
            .due_day
            .or_else(|| Ymd::parse(&op.next_due_date).map(|d| d.day))
            .unwrap_or(start.day);
        let first_a = op.current_period_anchor_day.unwrap_or(sub_dd);
        (first_a, sub_dd)
    } else if let Some(dd) = input.due_day {
        (dd, dd)
    } else if let Some(fd) = input.first_due_date.as_deref().and_then(Ymd::parse) {
        (fd.day, fd.day)
    } else {
        (start.day, start.day)
    };
    // Map explicit DUE_DATE newDueDate -> target anchor day (honoring optional `dueDay`, #78!)
    let mut due_move_anchors: std::collections::HashMap<Ymd, u8> = std::collections::HashMap::new();
    for (eff, _, ch) in &parsed_changes {
        if *eff > snapshot {
            continue;
        }
        if let ServicingChange::DueDate {
            due_date,
            new_due_date,
            due_day,
            ..
        } = ch
        {
            if let (Some(td), Some(nd)) = (Ymd::parse(due_date), Ymd::parse(new_due_date)) {
                if td >= *eff {
                    due_move_anchors.insert(nd, due_day.unwrap_or(nd.day));
                }
            }
        }
    }
    let (period_anchors, post_last_bill_anchor) = period_due_days(
        input,
        &bill_due_dates_all,
        onboarding_unpaid_count,
        first_anchor,
        subsequent_opening_due_day,
        &due_move_anchors,
    );
    let anchor_day = period_anchors
        .get(onboarding_unpaid_count)
        .copied()
        .unwrap_or(first_anchor);
    let use_anchor_for_conv_fp = matches!(
        input.payment_frequency,
        crate::servicing::PaymentFrequency::Monthly | crate::servicing::PaymentFrequency::SemiMonthly
    );
    let p1_due_fp = bill_due_dates_all.get(onboarding_unpaid_count).copied();
    let p1_clamp_31st_fp = |feb: u8| -> bool {
        match input.opening.as_ref() {
            None => us30_period_clamps_31st(start, p1_due_fp, feb),
            Some(o) => match o.current_period_start.as_deref().and_then(Ymd::parse) {
                Some(ps) => us30_period_clamps_31st(ps, p1_due_fp, feb),
                None => feb >= 30,
            },
        }
    };
    let us30_enc_fp = |clamp_31: bool, feb: u8| -> u8 {
        if input.convention == DayCountConvention::Thirty360Us {
            if !use_anchor_for_conv_fp {
                encode_us30_anchor(0, feb >= 30)
            } else {
                encode_us30_anchor(feb, clamp_31)
            }
        } else {
            feb
        }
    };
    let anchor_origin_fp = input
        .opening
        .as_ref()
        .and_then(|o| o.current_period_start.as_deref().and_then(Ymd::parse))
        .map_or(schedule_start_common, |ps| ps.min(schedule_start_common));
    let mut anchor_schedule: Vec<(Ymd, u8)> = Vec::new();
    let first_period_uses_anchor_fp = !use_anchor_for_conv_fp
        && input
            .opening
            .as_ref()
            .and_then(|o| o.current_period_payment_frequency)
            .is_some_and(|pf| {
                matches!(
                    pf,
                    crate::servicing::PaymentFrequency::Monthly
                        | crate::servicing::PaymentFrequency::SemiMonthly
                )
            });
    if use_anchor_for_conv_fp {
        let mut prev_c = us30_enc_fp(p1_clamp_31st_fp(anchor_day), anchor_day);
        anchor_schedule.push((anchor_origin_fp, prev_c));
        for k in (onboarding_unpaid_count + 1)..bill_due_dates_all.len() {
            let ck = us30_enc_fp(
                us30_period_clamps_31st(bill_due_dates_all[k - 1], Some(bill_due_dates_all[k]), period_anchors[k]),
                period_anchors[k],
            );
            if ck != prev_c {
                anchor_schedule.push((bill_due_dates_all[k - 1], ck));
                prev_c = ck;
            }
        }
        // Issue #72: If the final bill's due date was moved, add post-last-bill anchor transition too!
        if let Some(&last_due) = bill_due_dates_all.last() {
            let post_c = us30_enc_fp(post_last_bill_anchor >= 30, post_last_bill_anchor);
            if post_c != prev_c {
                anchor_schedule.push((last_due, post_c));
            }
        }
    } else if first_period_uses_anchor_fp {
        let p1_c = if input.convention == DayCountConvention::Thirty360Us {
            encode_us30_anchor(anchor_day, p1_clamp_31st_fp(anchor_day))
        } else {
            anchor_day
        };
        anchor_schedule.push((anchor_origin_fp, p1_c));
        if let Some(&first_due) = bill_due_dates_all.get(onboarding_unpaid_count) {
            let post_c = if input.convention == DayCountConvention::Thirty360Us {
                encode_us30_anchor(0, post_last_bill_anchor >= 30)
            } else {
                0
            };
            if post_c != p1_c {
                anchor_schedule.push((first_due, post_c));
            }
        }
    } else if input.convention == DayCountConvention::Thirty360Us {
        anchor_schedule.push((anchor_origin_fp, encode_us30_anchor(0, anchor_day >= 30)));
    }

    let effective_anchor_opt = if use_anchor_for_conv_fp
        || first_period_uses_anchor_fp
        || input.convention == DayCountConvention::Thirty360Us
    {
        anchor_schedule.first().map(|&(_, c)| c)
    } else {
        None
    };

    // Collect skipped periods and waived/at-end intervals (#51, #191, #192)
    let agreement_effs_fp: Vec<Ymd> = parsed_changes
        .iter()
        .filter(|(eff, _, ch)| {
            *eff <= snapshot
                && matches!(ch, ServicingChange::Modify { .. } | ServicingChange::Frequency { .. })
        })
        .map(|(eff, _, _)| *eff)
        .collect();
    let mut skipped_set: std::collections::HashSet<u32> = input.skipped_periods.iter().copied().collect();
    let mut skip_rules: std::collections::HashMap<u32, SkipInterestRule> = std::collections::HashMap::new();
    for (eff, _, ch) in &parsed_changes {
        if *eff > snapshot {
            continue;
        }
        let ServicingChange::Skip { id, due_date, interest, .. } = ch else {
            continue;
        };
        // #191: A new agreement (`MODIFY`, `FREQUENCY`) replaces any earlier skip on or before it.
        if agreement_effs_fp.iter().any(|&a| a >= *eff) {
            continue;
        }
        // The engine leaves out a skip of a payment that was already made (#123).
        if report
            .warnings
            .iter()
            .any(|w| w.code == "SKIP_ALREADY_PAID" && w.id.as_ref() == Some(id))
        {
            continue;
        }
        let Some(td) = Ymd::parse(due_date) else {
            continue;
        };
        if td < *eff {
            continue;
        }
        if let Some(pos) = bill_due_dates_all
            .iter()
            .enumerate()
            .skip(onboarding_unpaid_count)
            .find(|&(_, &d)| d == td)
            .map(|(i, _)| i)
        {
            let pno = report.bills[pos].bill_no;
            skipped_set.insert(pno);
            skip_rules.insert(pno, *interest);
        }
    }
    let mut waived_skip_intervals: Vec<(Ymd, Ymd)> = Vec::new();
    let mut at_end_skip_intervals: Vec<(Ymd, Ymd)> = Vec::new();
    // #192: Months that cost nothing from their first day on (skipped with `WAIVED` and still active).
    let mut waived_months: Vec<(Ymd, Ymd)> = Vec::new();
    for (idx, b) in report.bills.iter().enumerate() {
        if idx < onboarding_unpaid_count {
            continue;
        }
        let pno = b.bill_no;
        if skipped_set.contains(&pno) {
            if let (Some(ps), Some(due)) = (Ymd::parse(&b.period_start), Ymd::parse(&b.due_date)) {
                match skip_rules.get(&pno).copied() {
                    Some(SkipInterestRule::Waived) => {
                        waived_skip_intervals.push((ps, due));
                        if idx + 1 < report.bills.len()
                            && b.scheduled_interest_cents == 0
                            && b.scheduled_principal_cents == 0
                        {
                            waived_months.push((ps, due));
                        }
                    }
                    Some(SkipInterestRule::AtEnd) => at_end_skip_intervals.push((ps, due)),
                    _ => {}
                }
            }
        }
    }

    match input.billing_model {
        BillingModel::DailySimpleInterest => {
            let has_non_standard_waterfall = input.allocation_strategy == AllocationStrategy::CustomOrder
                && !input.custom_waterfall.is_empty()
                && input.custom_waterfall != ["FEES", "INTEREST", "PRINCIPAL"];
            let has_special_deposits = input.deposits.iter().any(|d| {
                !d.active
                    || d.is_adhoc_refund
                    || !d.refunds.is_empty()
                    || d.returned_date.is_some()
                    || !d.apply_to.is_empty()
                    || !is_known(&d.entered_date)
            });
            let pure_dsi_oracle = input.per_term_fees.is_empty()
                && input.fees.is_empty()
                && input.interest_adjustments.is_empty()
                && input.balance_modifications.is_empty()
                && input.opening.is_none()
                && input.changes.is_empty()
                && input.due_date_overrides.is_empty()
                && input.skipped_periods.is_empty()
                && anchor_schedule.len() <= 1
                && input.small_balance_cents == 0
                && input.early_installments == EarlyInstallmentRule::OnReceipt
                && !has_special_deposits
                && !has_non_standard_waterfall
                && !has_cap_sa_or_mod
                && input.first_due_date.is_none()
                && input.due_day.is_none()
                && input.due_days.is_none()
                && input.payment_frequency == crate::servicing::PaymentFrequency::Monthly
                && input.origination_fee_rebate_method == crate::servicing::OriginationFeeRebateMethod::None
                && snapshot >= start;

            if pure_dsi_oracle {
                let dsi_payments: Vec<DsiReceipt> = input
                    .deposits
                    .iter()
                    .filter(|d| Ymd::parse(&d.effective_date).map(|dt| dt <= snapshot).unwrap_or(false))
                    .map(|d| DsiReceipt {
                        id: d.id.clone(),
                        date: d.effective_date.clone(),
                        amount_cents: d.amount_cents,
                        principal_only: false,
                    })
                    .collect();
                let dsi_rates: Vec<DsiRateSegment> = rate_overrides_m
                    .iter()
                    .map(|&(d, rm)| DsiRateSegment {
                        effective_date: d.to_iso(),
                        annual_rate_bps: (rm + 50) / 100,
                        annual_rate_pct: Some((rm as f64) / 10_000.0),
                    })
                    .collect();
                let dsi_in = DsiInput {
                    start_date: input.start_date.clone(),
                    principal_cents: input.principal_cents,
                    annual_rate_bps: (base_rate_m + 50) / 100,
                    annual_rate_pct: Some((base_rate_m as f64) / 10_000.0),
                    convention: input.convention,
                    rounding_mode: input.rounding_mode,
                    interest_rounding_rule: input.interest_rounding_rule,
                    due_day: Some(anchor_day),
                    first_due_date: None,
                    due_dates: if input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod {
                        bill_due_dates_all.iter().map(|d| d.to_iso()).collect()
                    } else {
                        Vec::new()
                    },
                    due_date_overrides: Vec::new(),
                    opening_unpaid_interest_cents: 0,
                    rate_changes: dsi_rates,
                    payments: dsi_payments,
                    as_of: Some(input.snapshot_date.clone()),
                };
                match replay_dsi_loan(&dsi_in) {
                    Ok(dsi) => {
                        if s.remaining_principal_cents != dsi.ending_principal_cents
                            || s.accrued_interest_to_snapshot_cents != dsi.ending_unpaid_interest_cents
                            || s.total_paid_interest_cents != dsi.total_paid_interest_cents
                            || s.total_paid_principal_cents != dsi.total_paid_principal_cents
                            || s.payoff_quote_cents != dsi.payoff_as_of_cents
                        {
                            return (
                                false,
                                format!(
                                    "DSI oracle mismatch vs replay_dsi_loan: servicing(prin={}, unpaidInt={}, paidInt={}, paidPrin={}, payoff={}) != dsi(prin={}, unpaidInt={}, paidInt={}, paidPrin={}, payoff={}).",
                                    s.remaining_principal_cents,
                                    s.accrued_interest_to_snapshot_cents,
                                    s.total_paid_interest_cents,
                                    s.total_paid_principal_cents,
                                    s.payoff_quote_cents,
                                    dsi.ending_principal_cents,
                                    dsi.ending_unpaid_interest_cents,
                                    dsi.total_paid_interest_cents,
                                    dsi.total_paid_principal_cents,
                                    dsi.payoff_as_of_cents,
                                ),
                            );
                        }
                        return (
                            true,
                            format!(
                                "DSI payoff ({}¢ = {}¢ principal + {}¢ unpaid interest) matched independent replay_dsi_loan oracle with 0¢ drift.",
                                s.payoff_quote_cents,
                                s.remaining_principal_cents,
                                s.accrued_interest_to_snapshot_cents
                            ),
                        );
                    }
                    Err(e) => {
                        return (false, format!("Independent replay_dsi_loan oracle failed: {}", e));
                    }
                }
            }

            // General DSI reconciliation (fees, refunds, opening, changes, balance mods, custom waterfall):
            let schedule_start = input
                .opening
                .as_ref()
                .and_then(|o| Ymd::parse(&o.as_of))
                .unwrap_or(start);
            let mut prin = input
                .opening
                .as_ref()
                .map(|o| o.principal_cents)
                .unwrap_or(input.principal_cents);
            let mut unpaid_int = input
                .opening
                .as_ref()
                .map(|o| o.unpaid_interest_cents)
                .unwrap_or(0);
            let mut cursor = schedule_start;

            let mut bal_mods: Vec<(Ymd, i64)> = Vec::new();
            for bm in &input.balance_modifications {
                if !is_known(&bm.entered_date) {
                    continue;
                }
                let Some(d) = Ymd::parse(&bm.effective_date) else {
                    return (false, format!("Invalid balance mod date: {}", bm.effective_date));
                };
                if d >= schedule_start && d <= snapshot {
                    bal_mods.push((d, bm.amount_cents));
                }
            }
            bal_mods.sort_by_key(|(d, _)| *d);
            let mut mod_idx = 0usize;

            let mut at_end_int = input
                .opening
                .as_ref()
                .map(|o| o.at_end_deferred_interest_cents)
                .unwrap_or(0);
            if let Some(own) = input
                .opening
                .as_ref()
                .and_then(|o| o.current_period_unpaid_interest_cents)
            {
                let opening_nb = input
                    .opening
                    .as_ref()
                    .map(|o| o.next_bill_deferred_interest_cents.max(0))
                    .unwrap_or(0);
                let open_month = |iv: &[(Ymd, Ymd)]| {
                    iv.iter()
                        .any(|&(a, b)| a <= schedule_start && schedule_start < b)
                };
                if open_month(&at_end_skip_intervals) {
                    let own_clamped = own.min(unpaid_int.saturating_add(opening_nb)).max(0);
                    unpaid_int -= own_clamped;
                    at_end_int = at_end_int.saturating_add(own_clamped);
                } else if open_month(&waived_skip_intervals) {
                    // #204 #4: Do not clamp waived open-period interest against negative interest credits.
                    unpaid_int = unpaid_int.saturating_sub(own.max(0));
                }
            }
            if let Some(nb) = input
                .opening
                .as_ref()
                .map(|o| o.next_bill_deferred_interest_cents)
                .filter(|&v| v > 0)
            {
                unpaid_int = unpaid_int.saturating_add(nb);
            }
            let mut at_end_rel = false;
            if input.opening.as_ref().is_some_and(|o| o.payments_left == 0) && at_end_int > 0 {
                unpaid_int = unpaid_int.saturating_add(at_end_int);
                at_end_int = 0;
                at_end_rel = true;
            }
            let opening_exact_carry = input.opening.as_ref().and_then(|o| {
                match (&o.accrual_carry_exact_num, &o.accrual_carry_exact_den) {
                    (Some(rn_s), Some(rd_s)) => {
                        let rn = rn_s.parse::<i64>().ok()?;
                        let rd = rd_s.parse::<i64>().ok()?;
                        if rd > 0 {
                            Some(DsiExactCarry {
                                rem_num: rn,
                                rem_den: rd,
                                booked_cents: o.accrual_carry_booked_cents,
                            })
                        } else {
                            None
                        }
                    }
                    _ => None,
                }
            });
            let has_rate_change_on_start = rate_overrides_m.iter().any(|&(d, _)| d == schedule_start);
            let mut wbp_state = if input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod {
                opening_exact_carry
                    .filter(|_| !has_rate_change_on_start)
                    .map(WithinBillingPeriodAccrual::from_carry)
                    .unwrap_or_else(WithinBillingPeriodAccrual::new)
            } else {
                WithinBillingPeriodAccrual::new()
            };
            let mut stretch_carry: Option<DsiExactCarry> =
                if matches!(
                    input.interest_rounding_rule,
                    DsiInterestRoundingRule::PerPayment | DsiInterestRoundingRule::KeepFraction
                ) && !has_rate_change_on_start
                {
                    opening_exact_carry
                } else {
                    None
                };
            let final_due_dsi = bill_due_dates_all.last().copied();
            let accrue_seg = |p: i64,
                              from: Ymd,
                              to: Ymd,
                              ui: &mut i64,
                              aei: &mut i64,
                              wbp: &mut WithinBillingPeriodAccrual,
                              sc: &mut Option<DsiExactCarry>|
             -> Result<(), String> {
                if p <= 0 || to <= from {
                    return Ok(());
                }
                if waived_skip_intervals.is_empty() && at_end_skip_intervals.is_empty() {
                    let acc = if input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod {
                        accrue_within_billing_period(
                            p,
                            from,
                            to,
                            effective_base_rate_m,
                            &rate_overrides_m,
                            input.convention,
                            input.rounding_mode,
                            anchor_day,
                            &anchor_schedule,
                            ppy,
                            &bill_due_dates_all,
                            wbp,
                            None,
                            None,
                        )?
                        .0
                    } else {
                        let (a, _, nc) = accrue_across_rates_and_anchors_with_carry(
                            p,
                            from,
                            to,
                            effective_base_rate_m,
                            &rate_overrides_m,
                            input.convention,
                            input.rounding_mode,
                            effective_anchor_opt,
                            &anchor_schedule,
                            ppy,
                            sc.take(),
                            None,
                            None,
                        )?;
                        *sc = if input.interest_rounding_rule == DsiInterestRoundingRule::KeepFraction {
                            nc.map(DsiExactCarry::keep_fraction_only)
                        } else {
                            nc
                        };
                        a
                    };
                    *ui = checked_add_i64(*ui, acc, "verifyDsiUnpaidInt")?;
                    return Ok(());
                }
                let mut cuts = vec![to];
                for &(a, b) in waived_skip_intervals.iter().chain(at_end_skip_intervals.iter()) {
                    if a > from && a < to {
                        cuts.push(a);
                    }
                    if b > from && b < to {
                        cuts.push(b);
                    }
                }
                cuts.sort();
                cuts.dedup();
                let mut cur = from;
                for seg_end in cuts {
                    if seg_end <= cur {
                        continue;
                    }
                    if waived_skip_intervals.iter().any(|&(a, b)| cur >= a && seg_end <= b) {
                        *sc = None;
                        cur = seg_end;
                        continue;
                    }
                    let at_end_iv = at_end_skip_intervals
                        .iter()
                        .find(|&&(a, b)| cur >= a && seg_end <= b)
                        .copied();
                    let in_at_end = at_end_iv.is_some();
                    let acc = if !in_at_end
                        && input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod
                    {
                        accrue_within_billing_period(
                            p,
                            cur,
                            seg_end,
                            effective_base_rate_m,
                            &rate_overrides_m,
                            input.convention,
                            input.rounding_mode,
                            anchor_day,
                            &anchor_schedule,
                            ppy,
                            &bill_due_dates_all,
                            wbp,
                            None,
                            None,
                        )?
                        .0
                    } else {
                        let (a, _, nc) = accrue_across_rates_and_anchors_with_carry(
                            p,
                            cur,
                            seg_end,
                            effective_base_rate_m,
                            &rate_overrides_m,
                            input.convention,
                            input.rounding_mode,
                            effective_anchor_opt,
                            &anchor_schedule,
                            ppy,
                            if at_end_iv.is_some_and(|(a, _)| cur == a) {
                                None
                            } else {
                                sc.take()
                            },
                            None,
                            None,
                        )?;
                        // Inside an `AT_END` period the exact fraction runs on until the skipped due date (#123).
                        *sc = if at_end_iv.is_some_and(|(_, b)| seg_end == b) {
                            None
                        } else {
                            nc
                        };
                        a
                    };
                    if in_at_end {
                        *aei = checked_add_i64(*aei, acc, "verifyDsiAtEndInt")?;
                    } else {
                        *ui = checked_add_i64(*ui, acc, "verifyDsiUnpaidInt")?;
                    }
                    cur = seg_end;
                }
                Ok(())
            };

            let advance = |target: Ymd,
                           p: &mut i64,
                           ui: &mut i64,
                           aei: &mut i64,
                           aer: &mut bool,
                           c: &mut Ymd,
                           mi: &mut usize,
                           wbp: &mut WithinBillingPeriodAccrual,
                           sc: &mut Option<DsiExactCarry>|
             -> Result<(), String> {
                while *mi < bal_mods.len() && bal_mods[*mi].0 <= target {
                    let (md, amt) = bal_mods[*mi];
                    *mi += 1;
                    if md > *c {
                        accrue_seg(*p, *c, md, ui, aei, wbp, sc)?;
                        *c = md;
                    }
                    let next_p = checked_add_i64(*p, amt, "verifyDsiPrin")?.max(0);
                    if next_p > MAX_MONETARY_CENTS {
                        return Err("DSI balance mod exceeded MAX_MONETARY_CENTS".into());
                    }
                    *p = next_p;
                    *sc = None;
                }
                if target > *c && *p > 0 {
                    accrue_seg(*p, *c, target, ui, aei, wbp, sc)?;
                    *c = target;
                } else if target > *c {
                    *c = target;
                }
                if !*aer && final_due_dsi.is_some_and(|fd| target >= fd) && *aei > 0 {
                    *ui = checked_add_i64(*ui, *aei, "verifyDsiUnpaidInt")?;
                    *aei = 0;
                    *aer = true;
                }
                Ok(())
            };

            let mut int_adjs: Vec<(Ymd, i64)> = Vec::new();
            for adj in &input.interest_adjustments {
                if !is_known(&adj.entered_date) {
                    continue;
                }
                if let Some(d) = Ymd::parse(&adj.effective_date) {
                    if d <= snapshot {
                        int_adjs.push((d, adj.amount_cents));
                    }
                }
            }
            int_adjs.sort_by_key(|(d, _)| *d);
            let mut adj_idx = 0usize;

            let has_forward_cash_refund = input.deposits.iter().any(|d| {
                if !d.active {
                    return false;
                }
                let Some(deff) = Ymd::parse(&d.effective_date) else { return false; };
                if d.is_adhoc_refund && deff <= snapshot {
                    return true;
                }
                d.refunds.iter().any(|r| {
                    is_known(&r.entered_date)
                        && r.mode == crate::servicing::RefundMode::CashRefund
                        && Ymd::parse(&r.effective_date).is_some_and(|rd| rd > deff && rd <= snapshot)
                })
            });
            if !has_forgive && !has_cap_sa_or_mod && s.written_off_small_balance_cents == 0 && !has_forward_cash_refund {
                let mut dsi_unused_credit_total = 0i64;
                let mut dsi_closed_by_credit = false;
                let mut dsi_fees_paid_so_far = 0i64;
                let mut dsi_close_dates: Vec<Ymd> = int_adjs
                    .iter()
                    .filter(|&&(_, amt)| amt < 0)
                    .map(|&(d, _)| d)
                    .collect();
                if !dsi_close_dates.is_empty() {
                    for f in &report.fee_ledger {
                        if let Some(wd) = f.waived_date.as_deref().and_then(Ymd::parse) {
                            if wd <= snapshot {
                                dsi_close_dates.push(wd);
                            }
                        }
                    }
                    dsi_close_dates.sort();
                    dsi_close_dates.dedup();
                }
                let mut dsi_cd_idx = 0usize;
                let dsi_assessed_fees_at = |cd: Ymd| -> i64 {
                    let mut sum = 0i64;
                    for b in &report.bills {
                        if Ymd::parse(&b.due_date).is_some_and(|d| d <= cd) {
                            sum = sum.saturating_add(b.scheduled_fees_cents.max(0));
                        }
                    }
                    for f in &report.fee_ledger {
                        let eff_ok = Ymd::parse(&f.effective_date).is_some_and(|d| d <= cd);
                        let not_waived = f.waived_date.as_deref().and_then(Ymd::parse).is_none_or(|w| cd < w);
                        if eff_ok && not_waived {
                            sum = sum.saturating_add(f.amount_cents.max(0));
                        }
                    }
                    sum
                };
                // #145 Missing #4: If early-settled with origination fee rebate, credit closing deposit's prin/int.
                let last_applied_dep_id = if report.highlights.is_paid_in_full && s.origination_fee_rebate_cents > 0 {
                    report
                        .deposit_traces
                        .iter()
                        .rev()
                        .find(|t| t.active && t.applied_as_of_snapshot && t.net_applied_cents > 0)
                        .map(|t| t.deposit_id.as_str())
                } else {
                    None
                };
                for t in report.deposit_traces.iter().filter(|t| t.active && t.applied_as_of_snapshot) {
                    if t.held_until_due_date.is_some() {
                        continue;
                    }
                    let net_cash = (t.gross_amount_cents - t.refunded_cents).max(0);
                    if net_cash == 0 {
                        continue;
                    }
                    let Some(eff) = Ymd::parse(&t.effective_date) else {
                        return (false, format!("Invalid trace effectiveDate: {}", t.effective_date));
                    };
                    while dsi_cd_idx < dsi_close_dates.len() && dsi_close_dates[dsi_cd_idx] < eff {
                        let cd = dsi_close_dates[dsi_cd_idx];
                        dsi_cd_idx += 1;
                        if !dsi_closed_by_credit {
                            let (mut pt, mut uit, mut aet, mut aert, mut ct, mut mit, mut wt, mut sct, mut ait) =
                                (prin, unpaid_int, at_end_int, at_end_rel, cursor, mod_idx, wbp_state.clone(), stretch_carry, adj_idx);
                            if advance(cd, &mut pt, &mut uit, &mut aet, &mut aert, &mut ct, &mut mit, &mut wt, &mut sct).is_ok() {
                                let before_p = pt;
                                while ait < int_adjs.len() && int_adjs[ait].0 <= cd {
                                    uit = uit.saturating_add(int_adjs[ait].1);
                                    if input.interest_adjustment_credit_to_principal && uit < 0 {
                                        let spill = (-uit).min(pt);
                                        pt -= spill;
                                        uit += spill;
                                    }
                                    ait += 1;
                                }
                                if dsi_assessed_fees_at(cd) <= dsi_fees_paid_so_far
                                    && (pt as i128) + (uit as i128) + (aet as i128) <= 0
                                {
                                    let cr = (-(uit.saturating_add(aet))).max(0).min(pt);
                                    dsi_unused_credit_total = dsi_unused_credit_total.saturating_add(cr);
                                    prin = 0; unpaid_int = 0; at_end_int = 0; at_end_rel = aert;
                                    cursor = ct; mod_idx = mit; wbp_state = wt; stretch_carry = None; adj_idx = ait;
                                    dsi_closed_by_credit = true;
                                } else if input.interest_adjustment_credit_to_principal && pt < before_p {
                                    prin = pt; unpaid_int = uit; at_end_int = aet; at_end_rel = aert;
                                    cursor = ct; mod_idx = mit; wbp_state = wt; stretch_carry = None; adj_idx = ait;
                                }
                            }
                        }
                    }
                    if !dsi_closed_by_credit {
                        if let Err(e) = advance(eff, &mut prin, &mut unpaid_int, &mut at_end_int, &mut at_end_rel, &mut cursor, &mut mod_idx, &mut wbp_state, &mut stretch_carry) {
                            return (false, format!("DSI independent replay error: {}", e));
                        }
                        if input.interest_rounding_rule != DsiInterestRoundingRule::KeepFraction {
                            stretch_carry = None;
                        }
                        while adj_idx < int_adjs.len() && int_adjs[adj_idx].0 <= eff {
                            unpaid_int = unpaid_int.saturating_add(int_adjs[adj_idx].1);
                            if input.interest_adjustment_credit_to_principal && unpaid_int < 0 {
                                let spill = (-unpaid_int).min(prin);
                                prin -= spill;
                                unpaid_int += spill;
                            }
                            adj_idx += 1;
                        }
                        if dsi_close_dates.binary_search(&eff).is_ok()
                            && dsi_assessed_fees_at(eff) <= dsi_fees_paid_so_far
                            && (prin as i128) + (unpaid_int as i128) + (at_end_int as i128) <= 0
                        {
                            let cr = (-(unpaid_int.saturating_add(at_end_int))).max(0).min(prin);
                            dsi_unused_credit_total = dsi_unused_credit_total.saturating_add(cr);
                            prin = 0; unpaid_int = 0; at_end_int = 0; stretch_carry = None;
                            dsi_closed_by_credit = true;
                        }
                    }
                    dsi_fees_paid_so_far = dsi_fees_paid_so_far.saturating_add(t.allocated_fees_cents);
                    if last_applied_dep_id == Some(t.deposit_id.as_str()) && s.origination_fee_rebate_cents > 0 {
                        let off_p = s.origination_fee_rebate_cents.min(prin);
                        prin -= off_p;
                        let r_left = s.origination_fee_rebate_cents - off_p;
                        if r_left > 0 && unpaid_int > 0 {
                            unpaid_int -= r_left.min(unpaid_int);
                        }
                    }
                    let avail_int = unpaid_int.max(0);
                    let mut dsi_credit_this_dep = 0i64;
                    if t.allocated_interest_cents < 0 {
                        let req_cr = -t.allocated_interest_cents;
                        let max_cr = (-unpaid_int - at_end_int).max(0).min(prin);
                        if t.allocated_principal_cents != prin || req_cr > max_cr {
                            return (
                                false,
                                format!(
                                    "DSI deposit {} applied invalid negative interest credit ({}¢, max={}¢, prin={}/{}).",
                                    t.deposit_id, t.allocated_interest_cents, max_cr, t.allocated_principal_cents, prin
                                ),
                            );
                        }
                        dsi_credit_this_dep = req_cr;
                        dsi_unused_credit_total = dsi_unused_credit_total.saturating_add(req_cr);
                    } else if prin > 0
                        && t.allocated_principal_cents == prin
                        && unpaid_int.saturating_add(at_end_int) < 0
                        && !input.deposits.iter().find(|d| d.id == t.deposit_id).is_some_and(|d| {
                            d.apply_to.len() == 1 && d.apply_to[0].eq_ignore_ascii_case("PRINCIPAL")
                        })
                    {
                        return (
                            false,
                            format!(
                                "DSI deposit {} closed loan while dropping negative interest credit ({}¢).",
                                t.deposit_id,
                                unpaid_int.saturating_add(at_end_int)
                            ),
                        );
                    }
                    let dsi_int_pay = t.allocated_interest_cents.saturating_add(dsi_credit_this_dep);
                    if t.allocated_principal_cents > prin
                        || (dsi_int_pay > avail_int
                            && !(at_end_int > 0
                                && t.allocated_principal_cents == prin
                                && dsi_int_pay <= avail_int.saturating_add(at_end_int)))
                    {
                        return (
                            false,
                            format!(
                                "DSI deposit {} over-allocated interest ({} > {}) or principal ({} > {}).",
                                t.deposit_id, t.allocated_interest_cents, avail_int, t.allocated_principal_cents, prin
                            ),
                        );
                    }
                    if dsi_credit_this_dep > 0 {
                        at_end_int = 0;
                        unpaid_int = 0;
                    } else if t.allocated_interest_cents > avail_int {
                        let from_at_end = t.allocated_interest_cents - avail_int;
                        at_end_int -= from_at_end;
                        unpaid_int -= avail_int;
                    } else {
                        unpaid_int -= t.allocated_interest_cents;
                    }
                    prin -= t.allocated_principal_cents;
                    if input.interest_rounding_rule == DsiInterestRoundingRule::KeepFraction && unpaid_int <= 0 {
                        stretch_carry = None;
                    }
                }
                while dsi_cd_idx < dsi_close_dates.len() && dsi_close_dates[dsi_cd_idx] <= snapshot {
                    let cd = dsi_close_dates[dsi_cd_idx];
                    dsi_cd_idx += 1;
                    if !dsi_closed_by_credit {
                        let (mut pt, mut uit, mut aet, mut aert, mut ct, mut mit, mut wt, mut sct, mut ait) =
                            (prin, unpaid_int, at_end_int, at_end_rel, cursor, mod_idx, wbp_state.clone(), stretch_carry, adj_idx);
                        if advance(cd, &mut pt, &mut uit, &mut aet, &mut aert, &mut ct, &mut mit, &mut wt, &mut sct).is_ok() {
                            let before_p = pt;
                            while ait < int_adjs.len() && int_adjs[ait].0 <= cd {
                                uit = uit.saturating_add(int_adjs[ait].1);
                                if input.interest_adjustment_credit_to_principal && uit < 0 {
                                    let spill = (-uit).min(pt);
                                    pt -= spill;
                                    uit += spill;
                                }
                                ait += 1;
                            }
                            if dsi_assessed_fees_at(cd) <= dsi_fees_paid_so_far
                                && (pt as i128) + (uit as i128) + (aet as i128) <= 0
                            {
                                let cr = (-(uit.saturating_add(aet))).max(0).min(pt);
                                dsi_unused_credit_total = dsi_unused_credit_total.saturating_add(cr);
                                prin = 0; unpaid_int = 0; at_end_int = 0; at_end_rel = aert;
                                cursor = ct; mod_idx = mit; wbp_state = wt; stretch_carry = None; adj_idx = ait;
                                dsi_closed_by_credit = true;
                            } else if input.interest_adjustment_credit_to_principal && pt < before_p {
                                prin = pt; unpaid_int = uit; at_end_int = aet; at_end_rel = aert;
                                cursor = ct; mod_idx = mit; wbp_state = wt; stretch_carry = None; adj_idx = ait;
                            }
                        }
                    }
                }
                if !dsi_closed_by_credit && snapshot >= cursor {
                    if let Err(e) = advance(snapshot, &mut prin, &mut unpaid_int, &mut at_end_int, &mut at_end_rel, &mut cursor, &mut mod_idx, &mut wbp_state, &mut stretch_carry) {
                        return (false, format!("DSI trailing accrual replay error: {}", e));
                    }
                }
                if !dsi_closed_by_credit {
                    while adj_idx < int_adjs.len() && int_adjs[adj_idx].0 <= snapshot {
                        unpaid_int = unpaid_int.saturating_add(int_adjs[adj_idx].1);
                        if input.interest_adjustment_credit_to_principal && unpaid_int < 0 {
                            let spill = (-unpaid_int).min(prin);
                            prin -= spill;
                            unpaid_int += spill;
                        }
                        adj_idx += 1;
                    }
                    if at_end_int > 0 {
                        unpaid_int = unpaid_int.saturating_add(at_end_int);
                    }
                    if prin > 0 && unpaid_int < 0 {
                        let open_cr = (-unpaid_int).min(prin);
                        dsi_unused_credit_total = dsi_unused_credit_total.saturating_add(open_cr);
                    }
                }
                let eff_unpaid_int = unpaid_int.max(0);
                let raw_payoff = prin
                    .checked_add(eff_unpaid_int)
                    .and_then(|v| v.checked_add(s.unpaid_fees_cents));
                let expected_payoff = if prin > 0 && dsi_unused_credit_total > 0 {
                    raw_payoff.map(|v| (v - dsi_unused_credit_total).max(s.unpaid_fees_cents))
                } else {
                    raw_payoff
                }
                .map(|v| {
                    if !report.highlights.is_paid_in_full {
                        (v - s.origination_fee_rebate_cents).max(0)
                    } else {
                        v
                    }
                });
                let mut trace_overpayment = 0i64;
                for t in report.deposit_traces.iter().filter(|t| t.active && t.applied_as_of_snapshot) {
                    match trace_overpayment.checked_add(t.unallocated_excess_cents) {
                        Some(v) => trace_overpayment = v,
                        None => return (false, "Overflow summing DSI trace unallocated excess.".into()),
                    }
                }
                if prin != s.remaining_principal_cents
                    || eff_unpaid_int != s.accrued_interest_to_snapshot_cents
                    || dsi_unused_credit_total != s.unused_interest_credit_cents
                    || expected_payoff != Some(s.payoff_quote_cents)
                    || trace_overpayment != s.unallocated_overpayment_cents
                    || report.highlights.overpayment_cents != s.unallocated_overpayment_cents
                {
                    return (
                        false,
                        format!(
                            "DSI ledger mismatch: expected(prin={}, unpaidInt={}, credit={}, payoff={:?}, overpay={}) != summary(prin={}, unpaidInt={}, credit={}, payoff={}, overpay={}).",
                            prin,
                            eff_unpaid_int,
                            dsi_unused_credit_total,
                            expected_payoff,
                            trace_overpayment,
                            s.remaining_principal_cents,
                            s.accrued_interest_to_snapshot_cents,
                            s.unused_interest_credit_cents,
                            s.payoff_quote_cents,
                            s.unallocated_overpayment_cents
                        ),
                    );
                }
                (
                    true,
                    format!(
                        "Independently reconciled DSI payoff ({}¢ = {}¢ principal + {}¢ unpaid interest + {}¢ unpaid fees) with 0¢ drift.",
                        s.payoff_quote_cents, s.remaining_principal_cents, s.accrued_interest_to_snapshot_cents, s.unpaid_fees_cents
                    ),
                )
            } else {
                let reason = if has_forgive {
                    "DSI_FORGIVE"
                } else if has_cap_sa_or_mod {
                    "DSI_MODIFY"
                } else if has_forward_cash_refund {
                    "DSI_FORWARD_CASH_REFUND"
                } else {
                    "DSI_SMALL_BALANCE_WRITEOFF"
                };
                if has_forward_cash_refund && !has_forgive && !has_cap_sa_or_mod && s.written_off_small_balance_cents == 0 {
                    verify_forward_cash_refund_conservation(input, report)
                } else {
                    skipped_checks.push(format!("INV_PAYOFF_IDENTITY:independent_recompute({})", reason));
                    (
                        true,
                        format!(
                            "Verified DSI payoff identity ({}¢ = {}¢ principal + {}¢ unpaid interest + {}¢ unpaid fees).",
                            s.payoff_quote_cents, s.remaining_principal_cents, s.accrued_interest_to_snapshot_cents, s.unpaid_fees_cents
                        ),
                    )
                }
            }
        }
        BillingModel::MonthlyOnBalance => {
            let has_forward_cash_refund_mob = input.deposits.iter().any(|d| {
                if !d.active {
                    return false;
                }
                let Some(deff) = Ymd::parse(&d.effective_date) else { return false; };
                if d.is_adhoc_refund && deff <= snapshot {
                    return true;
                }
                d.refunds.iter().any(|r| {
                    is_known(&r.entered_date)
                        && r.mode == crate::servicing::RefundMode::CashRefund
                        && Ymd::parse(&r.effective_date).is_some_and(|rd| rd > deff && rd <= snapshot)
                })
            });
            if !has_forgive && !has_cap_sa_or_mod && s.written_off_small_balance_cents == 0 && !has_forward_cash_refund_mob {
                let schedule_start = input
                    .opening
                    .as_ref()
                    .and_then(|o| Ymd::parse(&o.as_of))
                    .unwrap_or(start);
                let onboarding_unpaid_count = input
                    .opening
                    .as_ref()
                    .map(|o| o.unpaid_bills.len())
                    .unwrap_or(0);
                let mut prin = input
                    .opening
                    .as_ref()
                    .map(|o| o.principal_cents)
                    .unwrap_or(input.principal_cents);
                let mut unpaid_int = input
                    .opening
                    .as_ref()
                    .map(|o| o.unpaid_interest_cents.saturating_add(o.next_bill_deferred_interest_cents))
                    .unwrap_or(0);
                let mut last_assessed = input
                    .opening
                    .as_ref()
                    .and_then(|o| o.interest_charged_through.as_ref())
                    .and_then(|s| Ymd::parse(s))
                    .unwrap_or(schedule_start);
                let opening_mob_anchor = last_assessed;
                let opening_mob_split: Option<(Ymd, i64, Option<i64>)> = input.opening.as_ref().and_then(|op| {
                    let sd_str = op.current_period_split_date.as_deref()?;
                    let sd = Ymd::parse(sd_str)?;
                    let pre = op.current_period_pre_split_interest_cents?;
                    if sd >= opening_mob_anchor && sd <= schedule_start {
                        Some((sd, pre, op.current_period_pre_split_whole_share_interest_cents))
                    } else {
                        None
                    }
                });
                let mut next_bi = onboarding_unpaid_count;
                let bill_due_dates = &bill_due_dates_all;
                while next_bi < bill_due_dates.len() && bill_due_dates[next_bi] <= last_assessed {
                    next_bi += 1;
                }
                let mut paid_early = false;
                let mut mob_at_end_int = input
                    .opening
                    .as_ref()
                    .map(|o| o.at_end_deferred_interest_cents)
                    .unwrap_or(0);
                let mut mob_at_end_rel = false;
                if input.opening.as_ref().is_some_and(|o| o.payments_left == 0) && mob_at_end_int > 0 {
                    unpaid_int = unpaid_int.saturating_add(mob_at_end_int);
                    mob_at_end_int = 0;
                    mob_at_end_rel = true;
                }
                let final_due_mob = bill_due_dates.last().copied();

                let mut bal_mods: Vec<(Ymd, i64)> = Vec::new();
                for bm in &input.balance_modifications {
                    if !is_known(&bm.entered_date) {
                        continue;
                    }
                    let Some(d) = Ymd::parse(&bm.effective_date) else {
                        return (false, format!("Invalid balance mod date: {}", bm.effective_date));
                    };
                    if d >= schedule_start && d <= snapshot {
                        bal_mods.push((d, bm.amount_cents));
                    }
                }
                bal_mods.sort_by_key(|(d, _)| *d);
                let mut mod_idx = 0usize;
                let mut mod_hist: Vec<(Ymd, i64, bool)> = Vec::new();
                let mob_period_by_days = input.partial_months.period_length_is_by_days();
                let mob_extra_by_days_default = input.partial_months.extra_principal_is_by_days();
                let mob_due_date_mode =
                    input.regular_payments_count_from == crate::servicing::RegularPaymentCountRule::DueDate;
                let init_mob_ob: i64 = if mob_due_date_mode {
                    input
                        .opening
                        .as_ref()
                        .filter(|o| o.payments_left > 0)
                        .map(|o| {
                            o.open_billed_principal_cents.unwrap_or_else(|| {
                                o.unpaid_bills
                                    .iter()
                                    .map(|ub| {
                                        ub.remaining_principal_cents.unwrap_or_else(|| {
                                            (ub.remaining_cents - ub.remaining_interest_cents.unwrap_or(0)).max(0)
                                        })
                                    })
                                    .fold(0i64, i64::saturating_add)
                            })
                        })
                        .unwrap_or(0)
                        .min(prin)
                } else {
                    0
                };
                let mob_ob_cell = std::cell::Cell::new(init_mob_ob);
                let mob_basis = |p: i64, nbi: usize| -> i64 {
                    if !mob_due_date_mode || nbi >= bill_due_dates.len() {
                        p
                    } else {
                        (p - mob_ob_cell.get()).max(0)
                    }
                };
                let push_ob_delta = |mh: &mut Vec<(Ymd, i64, bool)>,
                                     d: Ymd,
                                     before_p: i64,
                                     after_p: i64,
                                     old_ob: i64,
                                     new_ob: i64,
                                     split: bool| {
                    let delta = if mob_due_date_mode {
                        (after_p - new_ob).max(0) - (before_p - old_ob).max(0)
                    } else {
                        after_p - before_p
                    };
                    if delta != 0 {
                        mh.push((d, delta, split));
                    }
                };
                // Twice a month (#143, #207): reconstruct exact per-bill due-day pairs strictly from input + changes
                // (never retroactively changing paid bills before a DUE_DATE move, and never depending on closingSnapshot.dueDays).
                let sm_first = input
                    .opening
                    .as_ref()
                    .and_then(|o| o.due_days)
                    .or(input.due_days)
                    .unwrap_or_else(|| {
                        let first = input
                            .first_due_date
                            .as_deref()
                            .and_then(Ymd::parse)
                            .unwrap_or(schedule_start);
                        crate::servicing::PaymentFrequency::default_semi_monthly_pair(first.day)
                    });

                let mut int_adjs: Vec<(Ymd, usize, i64)> = Vec::new();
                for (idx, adj) in input.interest_adjustments.iter().enumerate() {
                    if !is_known(&adj.entered_date) {
                        continue;
                    }
                    let Some(d) = Ymd::parse(&adj.effective_date) else {
                        return (false, format!("Invalid interest adjustment date: {}", adj.effective_date));
                    };
                    if d <= snapshot {
                        int_adjs.push((d, idx, adj.amount_cents));
                    }
                }
                int_adjs.sort_by_key(|(d, idx, _)| (*d, *idx));
                let mut adj_idx = 0usize;

                let mut bill_freqs = vec![input.payment_frequency; bill_due_dates.len()];
                if let Some((as_of, pf)) = input
                    .opening
                    .as_ref()
                    .and_then(|o| Some((Ymd::parse(&o.as_of)?, o.current_period_payment_frequency?)))
                {
                    if let Some(fi) = bill_due_dates.iter().position(|&d| d > as_of) {
                        bill_freqs[fi] = pf;
                    }
                }
                let mut freq_changes: Vec<(Ymd, Ymd, crate::servicing::PaymentFrequency)> = Vec::new();
                for c in &input.changes {
                    if let ServicingChange::Frequency {
                        effective_date,
                        entered_date,
                        payment_frequency,
                        first_due_date,
                        ..
                    } = c
                    {
                        if is_known(entered_date) {
                            if let (Some(ed), Some(fd)) = (Ymd::parse(effective_date), Ymd::parse(first_due_date)) {
                                if ed <= snapshot {
                                    freq_changes.push((ed, fd, *payment_frequency));
                                }
                            }
                        }
                    }
                }
                freq_changes.sort_by_key(|&(ed, fd, _)| (ed, fd));
                for &(_, fd, pf) in &freq_changes {
                    for (bi, &dd) in bill_due_dates.iter().enumerate() {
                        if dd >= fd {
                            bill_freqs[bi] = pf;
                        }
                    }
                }
                let mut freq_forced_by_days: std::collections::HashSet<usize> = std::collections::HashSet::new();
                if let Some(as_of) = input
                    .opening
                    .as_ref()
                    .filter(|o| o.current_period_forced_by_days)
                    .and_then(|o| Ymd::parse(&o.as_of))
                {
                    if let Some(fi) = bill_due_dates.iter().position(|&d| d > as_of) {
                        freq_forced_by_days.insert(fi);
                    }
                }
                let mut bill_sm_pairs: Vec<[u8; 2]> = vec![sm_first; bill_due_dates.len()];
                for &(eff_d, _, ch) in &parsed_changes {
                    if eff_d > snapshot {
                        continue;
                    }
                    match ch {
                        ServicingChange::DueDate {
                            due_date,
                            new_due_date,
                            due_day,
                            ..
                        } => {
                            if let (Some(td), Some(nd)) = (Ymd::parse(due_date), Ymd::parse(new_due_date)) {
                                if td >= eff_d {
                                    if let Some(pos) = bill_due_dates.iter().position(|&dd| dd == nd) {
                                        let new_p = crate::servicing::PaymentFrequency::default_semi_monthly_pair(
                                            due_day.unwrap_or(nd.day),
                                        );
                                        for pair_slot in bill_sm_pairs.iter_mut().skip(pos + 1) {
                                            *pair_slot = new_p;
                                        }
                                    }
                                }
                            }
                        }
                        ServicingChange::Frequency {
                            payment_frequency: crate::servicing::PaymentFrequency::SemiMonthly,
                            first_due_date,
                            due_days,
                            ..
                        } => {
                            if let Some(fd) = Ymd::parse(first_due_date) {
                                let new_p = due_days
                                    .filter(|p| p[0] >= 1 && p[0] < p[1] && p[1] <= 31)
                                    .unwrap_or_else(|| {
                                        crate::servicing::PaymentFrequency::default_semi_monthly_pair(fd.day)
                                    });
                                for (bi, &dd) in bill_due_dates.iter().enumerate() {
                                    if dd >= fd {
                                        bill_sm_pairs[bi] = new_p;
                                    }
                                }
                            }
                        }
                        ServicingChange::Modify { first_due_date, .. } => {
                            if let Some(fd) = Ymd::parse(first_due_date) {
                                if let Some(pos) = bill_due_dates.iter().position(|&dd| dd >= fd) {
                                    if bill_freqs[pos] == crate::servicing::PaymentFrequency::SemiMonthly {
                                        let cur_p = bill_sm_pairs[pos];
                                        let dim = crate::date::days_in_month(fd.year, fd.month);
                                        if fd.day != cur_p[0].min(dim) && fd.day != cur_p[1].min(dim) {
                                            let new_p = crate::servicing::PaymentFrequency::default_semi_monthly_pair(fd.day);
                                            for pair_slot in bill_sm_pairs.iter_mut().skip(pos) {
                                                *pair_slot = new_p;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                for &(_, fd, pf) in &freq_changes {
                    if let Some(bi) = bill_due_dates.iter().position(|&dd| dd == fd) {
                        let ps = if bi > 0 { bill_due_dates[bi - 1] } else { schedule_start };
                        let anc = period_anchors.get(bi).copied().unwrap_or(anchor_day);
                        let pair = bill_sm_pairs.get(bi).copied().unwrap_or(sm_first);
                        if !pf.is_whole_period(ps, fd, anc, pair) {
                            freq_forced_by_days.insert(bi);
                        }
                    }
                }
                // #192: Days inside a waived month cost nothing; days before and after are charged as usual.
                let in_waived_month = |from: Ymd, to: Ymd| waived_months.iter().any(|&(a, b)| a < to && b > from);
                let wps_for_bi = |from_d: Ymd, to_d: Ymd, bi: usize| -> Option<(Ymd, Ymd, u32)> {
                    let b = report.bills.get(bi)?;
                    let p_due = *bill_due_dates.get(bi)?;
                    let p_start = Ymd::parse(&b.period_start)?;
                    let pf = bill_freqs.get(bi).copied().unwrap_or(input.payment_frequency);
                    let anc = period_anchors.get(bi).copied().unwrap_or(anchor_day);
                    let pair = bill_sm_pairs.get(bi).copied().unwrap_or(sm_first);
                    crate::servicing::mob_whole_period_share_at(
                        from_d,
                        to_d,
                        p_start,
                        p_due,
                        pf,
                        anc,
                        pair,
                        freq_forced_by_days.contains(&bi) || in_waived_month(p_start, p_due),
                        rate_timeline.has_suspension_in(p_start, p_due),
                    )
                };
                let stub_by_days = |from_d: Ymd, to_d: Ymd, p_at_to: i64, mh: &[(Ymd, i64, bool)], cap_whole: bool, whole_period_share: Option<(Ymd, Ymd, u32)>| -> Result<i64, String> {
                    if p_at_to <= 0 || to_d <= from_d {
                        return Ok(0);
                    }
                    let (has_mid_split, eff_base_s, eff_rates_s) = crate::servicing::mob_period_rate_plan(
                        &rate_timeline,
                        &rate_overrides_m,
                        effective_base_rate_m,
                        from_d,
                        to_d,
                        mob_period_by_days,
                        None,
                    );
                    let sr = eff_base_s;
                    let b_ppy = bill_due_dates
                        .iter()
                        .position(|&d| d >= to_d)
                        .and_then(|i| bill_freqs.get(i).copied())
                        .unwrap_or(input.payment_frequency)
                        .periods_per_year_u32();
                    let active_open_split = opening_mob_split
                        .filter(|&(sd, _, _)| from_d == opening_mob_anchor && to_d >= sd)
                        .map(|(sd, pre_dc, pre_wps)| {
                            (sd, if whole_period_share.is_some() { pre_wps.unwrap_or(pre_dc) } else { pre_dc })
                        });
                    let whole_cap = if !mob_period_by_days && !has_mid_split && active_open_split.is_none() && cap_whole {
                        let num = (p_at_to as i128)
                            .checked_mul(sr as i128)
                            .ok_or_else(|| "verifyMob whole cap overflow".to_string())?;
                        let den = (b_ppy as i128) * 1_000_000i128;
                        Some(crate::i128_to_i64_checked(
                            round_rational(num, den, input.rounding_mode),
                            "verifyMobWholeCap",
                        )?)
                    } else {
                        None
                    };
                    let eff_rates_s: &[(Ymd, i64)] = &eff_rates_s;
                    // After the last due date no whole month follows, so every change counts from its own date (#141).
                    let past_last_due = final_due_mob.is_some_and(|last| from_d >= last);
                    let split_floor = active_open_split.map(|(sd, _)| sd).unwrap_or(from_d);
                    let mid: Vec<(Ymd, i64)> = mh
                        .iter()
                        .copied()
                        .filter(|&(d, a, split)| (split || past_last_due) && a != 0 && d > split_floor && d <= to_d)
                        .map(|(d, a, _)| (d, a))
                        .collect();
                    if mid.is_empty() && active_open_split.is_none() {
                        let (mut acc, _) = crate::servicing::mob_accrue_across_rates_and_anchors(
                            p_at_to,
                            from_d,
                            to_d,
                            eff_base_s,
                            eff_rates_s,
                            input.convention,
                            input.rounding_mode,
                            effective_anchor_opt,
                            &anchor_schedule,
                            ppy,
                            whole_period_share,
                            None,
                            None,
                        )?;
                        if let Some(c) = whole_cap {
                            acc = acc.min(c);
                        }
                        return Ok(acc);
                    }
                    let delta_sum: i64 = mid.iter().map(|&(_, a)| a).sum();
                    let mut sp = (p_at_to - delta_sum).max(0);
                    let mut max_sp = sp.max(p_at_to);
                    if active_open_split.is_some() {
                        if let Some(osp) = input.opening.as_ref().and_then(|o| o.scheduled_principal_cents) {
                            max_sp = max_sp.max(osp);
                        }
                    }
                    let (mut sc, mut tot) = match active_open_split {
                        Some((sd, pre_int)) => (sd, pre_int),
                        None => (from_d, 0i64),
                    };
                    for (md, amt) in mid {
                        if md > sc && sp > 0 {
                            let (acc, _) = crate::servicing::mob_accrue_across_rates_and_anchors(
                                sp,
                                sc,
                                md,
                                eff_base_s,
                                eff_rates_s,
                                input.convention,
                                input.rounding_mode,
                                effective_anchor_opt,
                                &anchor_schedule,
                                ppy,
                                whole_period_share,
                                None,
                                None,
                            )?;
                            tot = tot.checked_add(acc).ok_or("verifyMob stub overflow")?;
                        }
                        sc = md;
                        sp = sp.checked_add(amt).ok_or("verifyMob seg prin overflow")?.max(0);
                        if sp > max_sp {
                            max_sp = sp;
                        }
                    }
                    if to_d > sc && sp > 0 {
                        let (acc, _) = crate::servicing::mob_accrue_across_rates_and_anchors(
                            sp,
                            sc,
                            to_d,
                            eff_base_s,
                            eff_rates_s,
                            input.convention,
                            input.rounding_mode,
                            effective_anchor_opt,
                            &anchor_schedule,
                            ppy,
                            whole_period_share,
                            None,
                            None,
                        )?;
                        tot = tot.checked_add(acc).ok_or("verifyMob stub overflow")?;
                    }
                    if !mob_period_by_days
                        && !mob_extra_by_days_default
                        && !has_mid_split
                        && cap_whole
                    {
                        let num = (max_sp as i128)
                            .checked_mul(sr as i128)
                            .ok_or_else(|| "verifyMob whole cap overflow".to_string())?;
                        let den = (b_ppy as i128) * 1_000_000i128;
                        let max_cap = crate::i128_to_i64_checked(
                            round_rational(num, den, input.rounding_mode),
                            "verifyMobWholeCap",
                        )?;
                        if tot > max_cap {
                            tot = max_cap;
                        }
                    }
                    Ok(tot)
                };

                let calc_stub = |from_d: Ymd, to_d: Ymd, p_at_to: i64, mh: &[(Ymd, i64, bool)], cap_whole: bool, whole_period_share: Option<(Ymd, Ymd, u32)>| -> Result<i64, String> {
                    if !in_waived_month(from_d, to_d) {
                        return stub_by_days(from_d, to_d, p_at_to, mh, cap_whole, whole_period_share);
                    }
                    let mut total = 0i64;
                    let mut cur = from_d;
                    let mut ivs: Vec<(Ymd, Ymd)> = waived_months.clone();
                    ivs.push((to_d, to_d));
                    ivs.sort();
                    for (a, b) in ivs {
                        let a = a.min(to_d);
                        if a > cur {
                            let later: i64 = mh
                                .iter()
                                .filter(|m| m.2 && m.0 > a && m.0 <= to_d)
                                .map(|m| m.1)
                                .fold(0i64, i64::saturating_add);
                            total = total
                                .checked_add(stub_by_days(cur, a, p_at_to.saturating_sub(later).max(0), mh, false, whole_period_share)?)
                                .ok_or("verifyMob stub overflow")?;
                        }
                        cur = cur.max(b);
                    }
                    Ok(total)
                };

                let mut bill_rem: Vec<i64> = report.bills.iter().map(|b| b.total_due_cents).collect();
                if let Some(op) = &input.opening {
                    if op.paid_ahead_cents > 0 {
                        let mut pa = op.paid_ahead_cents;
                        for br in bill_rem.iter_mut().skip(onboarding_unpaid_count) {
                            if pa <= 0 {
                                break;
                            }
                            let take = pa.min(*br);
                            *br -= take;
                            pa -= take;
                        }
                    }
                }
                let assess_bill = |bi: usize,
                                   p: i64,
                                   bill_rem_bi: i64,
                                   ui: &mut i64,
                                   aei: &mut i64,
                                   aer: &mut bool,
                                   last_a: &mut Ymd,
                                   mh: &[(Ymd, i64, bool)]|
                 -> Result<(), String> {
                    let due_d = bill_due_dates[bi];
                    let period_start = *last_a;
                    let sched_period = report.bills[bi].bill_no;
                    let is_skip = skipped_set.contains(&sched_period);
                    let srule = skip_rules.get(&sched_period).copied();
                    if is_skip && srule == Some(SkipInterestRule::Waived) {
                        *last_a = due_d;
                        return Ok(());
                    }
                    let basis = if mob_due_date_mode {
                        (p - mob_ob_cell.get()).max(0)
                    } else {
                        p
                    };
                    let mut assessed = 0i64;
                    if basis > 0 && due_d > period_start {
                        let (has_mid_split, rate_at_start_m, _) = crate::servicing::mob_period_rate_plan(
                            &rate_timeline,
                            &rate_overrides_m,
                            effective_base_rate_m,
                            period_start,
                            due_d,
                            mob_period_by_days,
                            None,
                        );
                        let has_split_bal = mh
                            .iter()
                            .any(|&(d, a, split)| split && a != 0 && d > period_start && d < due_d);
                        let anc = period_anchors.get(bi).copied().unwrap_or(anchor_day);
                        let bf = bill_freqs.get(bi).copied().unwrap_or(input.payment_frequency);
                        let b_ppy = bf.periods_per_year_u32();
                        let pair = bill_sm_pairs.get(bi).copied().unwrap_or(sm_first);
                        let is_std = bf.is_whole_period(period_start, due_d, anc, pair);
                        let has_open_split = opening_mob_split.is_some() && period_start == opening_mob_anchor;
                        let use_by_days = has_mid_split
                            || (mob_period_by_days && !is_std)
                            || has_split_bal
                            || has_open_split
                            || in_waived_month(period_start, due_d)
                            || freq_forced_by_days.contains(&bi);
                        let monthly_int = if use_by_days {
                            calc_stub(period_start, due_d, basis, mh, !is_std && !freq_forced_by_days.contains(&bi), wps_for_bi(period_start, due_d, bi))?
                        } else {
                            let num = (basis as i128)
                                .checked_mul(rate_at_start_m as i128)
                                .ok_or_else(|| "MONTHLY_ON_BALANCE verify interest overflow".to_string())?;
                            let den = (b_ppy as i128) * 1_000_000i128;
                            crate::i128_to_i64_checked(
                                round_rational(num, den, input.rounding_mode),
                                "verifyMobMonthlyInt",
                            )?
                        };
                        assessed = monthly_int;
                        if is_skip && srule == Some(SkipInterestRule::AtEnd) {
                            *aei = aei.checked_add(monthly_int).ok_or("verifyMob atEnd overflow")?;
                        } else {
                            *ui = ui
                                .checked_add(monthly_int)
                                .ok_or_else(|| "MONTHLY_ON_BALANCE verify unpaid interest overflow".to_string())?;
                        }
                    }
                    let is_io_bi = bi >= onboarding_unpaid_count
                        && (bi - onboarding_unpaid_count) < input.interest_only_periods as usize;
                    if mob_due_date_mode && !is_skip && !is_io_bi && bi + 1 < report.bills.len() {
                        let b = &report.bills[bi];
                        let unpaid_bf = if input.fees_count_toward_delinquency {
                            (b.scheduled_fees_cents - b.paid_fees_cents).max(0)
                        } else {
                            0
                        };
                        let open_bill_pi = (bill_rem_bi - unpaid_bf).max(0);
                        let bp_part = (open_bill_pi - assessed).max(0).min(basis);
                        if bp_part > 0 {
                            mob_ob_cell.set(mob_ob_cell.get().saturating_add(bp_part).min(p));
                        }
                    }
                    *last_a = due_d;
                    if !*aer && final_due_mob.is_some_and(|fd| due_d >= fd) && *aei > 0 {
                        *ui = ui.checked_add(*aei).ok_or("verifyMob atEnd release overflow")?;
                        *aei = 0;
                        *aer = true;
                    }
                    Ok(())
                };

                let advance_mob = |target: Ymd,
                                   p: &mut i64,
                                   ui: &mut i64,
                                   aei: &mut i64,
                                   aer: &mut bool,
                                   nbi: &mut usize,
                                   last_a: &mut Ymd,
                                   mi: &mut usize,
                                   mh: &mut Vec<(Ymd, i64, bool)>,
                                   pe: &mut bool,
                                   br_slice: &[i64]|
                 -> Result<(), String> {
                    loop {
                        let nm = if *mi < bal_mods.len() && bal_mods[*mi].0 <= target {
                            Some(bal_mods[*mi].0)
                        } else {
                            None
                        };
                        let nd = if !*pe && *nbi < bill_due_dates.len() && bill_due_dates[*nbi] <= target {
                            Some(bill_due_dates[*nbi])
                        } else {
                            None
                        };
                        match (nm, nd) {
                            (None, None) => break,
                            (Some(md), None) => {
                                let (_, amt) = bal_mods[*mi];
                                *mi += 1;
                                let before = *p;
                                let old_ob = mob_ob_cell.get();
                                *p = p.checked_add(amt).ok_or("verifyMob prin overflow")?.max(0);
                                let new_ob = old_ob.min(*p);
                                mob_ob_cell.set(new_ob);
                                let _actual = *p - before;
                                push_ob_delta(mh, md, before, *p, old_ob, new_ob, mob_extra_by_days_default);
                                if *pe && *p > 0 {
                                    // An advance after the payoff reopens the loan.
                                    *pe = false;
                                    while *nbi < bill_due_dates.len() && bill_due_dates[*nbi] <= md {
                                        *last_a = bill_due_dates[*nbi];
                                        *nbi += 1;
                                    }
                                }
                            }
                            (None, Some(_)) => {
                                let bi = *nbi;
                                *nbi += 1;
                                assess_bill(bi, *p, br_slice[bi], ui, aei, aer, last_a, mh)?;
                            }
                            (Some(md), Some(dd)) => {
                                if md < dd {
                                    let (_, amt) = bal_mods[*mi];
                                    *mi += 1;
                                    let before = *p;
                                    let old_ob = mob_ob_cell.get();
                                    *p = p.checked_add(amt).ok_or("verifyMob prin overflow")?.max(0);
                                    let new_ob = old_ob.min(*p);
                                    mob_ob_cell.set(new_ob);
                                    push_ob_delta(mh, md, before, *p, old_ob, new_ob, mob_extra_by_days_default);
                                } else {
                                    let bi = *nbi;
                                    *nbi += 1;
                                    assess_bill(bi, *p, br_slice[bi], ui, aei, aer, last_a, mh)?;
                                }
                            }
                        }
                    }
                    Ok(())
                };

                let dep_meta: std::collections::HashMap<&str, &crate::servicing::ServicingDeposit> =
                    input.deposits.iter().map(|d| (d.id.as_str(), d)).collect();
                let mut mob_unused_credit_total = 0i64;
                let mut mob_fees_paid_so_far = 0i64;
                let mut mob_close_dates: Vec<Ymd> = int_adjs
                    .iter()
                    .filter(|&&(_, _, amt)| amt < 0)
                    .map(|&(d, _, _)| d)
                    .collect();
                if !mob_close_dates.is_empty() {
                    for f in &report.fee_ledger {
                        if let Some(wd) = f.waived_date.as_deref().and_then(Ymd::parse) {
                            if wd <= snapshot {
                                mob_close_dates.push(wd);
                            }
                        }
                    }
                    mob_close_dates.sort();
                    mob_close_dates.dedup();
                }
                let mut mob_cd_idx = 0usize;
                let mob_assessed_fees_at = |cd: Ymd| -> i64 {
                    let mut sum = 0i64;
                    for b in &report.bills {
                        if Ymd::parse(&b.due_date).is_some_and(|d| d <= cd) {
                            sum = sum.saturating_add(b.scheduled_fees_cents.max(0));
                        }
                    }
                    for f in &report.fee_ledger {
                        let eff_ok = Ymd::parse(&f.effective_date).is_some_and(|d| d <= cd);
                        let not_waived = f.waived_date.as_deref().and_then(Ymd::parse).is_none_or(|w| cd < w);
                        if eff_ok && not_waived {
                            sum = sum.saturating_add(f.amount_cents.max(0));
                        }
                    }
                    sum
                };
                // Legacy fallback (#158): when handed off mid-month without `currentPeriodSplitDate`,
                // honor the snapshot's own `accruedSinceDueDateCents` relative to today's principal.
                if opening_mob_split.is_none() {
                    if let Some(op) = input.opening.as_ref() {
                        let next_is_io = next_bi >= onboarding_unpaid_count
                            && next_bi - onboarding_unpaid_count < input.interest_only_periods as usize;
                        if op.accrued_since_due_date_cents > 0
                            && !next_is_io
                            && next_bi < bill_due_dates.len()
                            && schedule_start < bill_due_dates[next_bi]
                            && !in_waived_month(last_assessed, schedule_start)
                        {
                            match calc_stub(last_assessed, schedule_start, mob_basis(prin, next_bi), &[], true, wps_for_bi(last_assessed, schedule_start, next_bi)) {
                                Ok(v) => {
                                    unpaid_int = unpaid_int.saturating_add(op.accrued_since_due_date_cents.saturating_sub(v));
                                }
                                Err(e) => return (false, e),
                            }
                        }
                    }
                }

                // #145 Missing #4: If early-settled with origination fee rebate, credit closing deposit's prin/int.
                let last_mob_applied_dep_id = if report.highlights.is_paid_in_full && s.origination_fee_rebate_cents > 0 {
                    report
                        .deposit_traces
                        .iter()
                        .rev()
                        .find(|t| t.active && t.applied_as_of_snapshot && t.net_applied_cents > 0)
                        .map(|t| t.deposit_id.as_str())
                } else {
                    None
                };
                for t in &report.deposit_traces {
                    if !t.active || !t.applied_as_of_snapshot || t.held_until_due_date.is_some() || t.net_applied_cents == 0 {
                        continue;
                    }
                    let Some(eff) = Ymd::parse(&t.effective_date) else {
                        return (false, format!("Invalid deposit trace date: {}", t.effective_date));
                    };
                    while mob_cd_idx < mob_close_dates.len() && mob_close_dates[mob_cd_idx] < eff {
                        let cd = mob_close_dates[mob_cd_idx];
                        mob_cd_idx += 1;
                        if !paid_early {
                            let (mut pt, mut uit, mut aet, mut aert, mut nbit, mut lat, mut mit, mut mht, mut pet, mut ait) =
                                (prin, unpaid_int, mob_at_end_int, mob_at_end_rel, next_bi, last_assessed, mod_idx, mod_hist.clone(), paid_early, adj_idx);
                            let saved_ob = mob_ob_cell.get();
                            if advance_mob(cd, &mut pt, &mut uit, &mut aet, &mut aert, &mut nbit, &mut lat, &mut mit, &mut mht, &mut pet, &bill_rem).is_ok() {
                                let before_p = pt;
                                while ait < int_adjs.len() && int_adjs[ait].0 <= cd {
                                    let adj_d = int_adjs[ait].0;
                                    uit = uit.saturating_add(int_adjs[ait].2);
                                    if input.interest_adjustment_credit_to_principal && uit < 0 {
                                        let spill = (-uit).min(pt);
                                        if spill > 0 {
                                            let bp = pt;
                                            let oob = mob_ob_cell.get();
                                            pt -= spill;
                                            uit += spill;
                                            let nob = oob.min(pt);
                                            mob_ob_cell.set(nob);
                                            push_ob_delta(&mut mht, adj_d, bp, pt, oob, nob, mob_extra_by_days_default);
                                        }
                                    }
                                    ait += 1;
                                }
                                let st = if !pet && pt > 0 && cd > lat {
                                    let hu = nbit < bill_due_dates.len()
                                        && cd < bill_due_dates[nbit]
                                        && !freq_forced_by_days.contains(&nbit);
                                    calc_stub(lat, cd, mob_basis(pt, nbit), &mht, hu, wps_for_bi(lat, cd, nbit)).unwrap_or(0)
                                } else {
                                    0
                                };
                                if mob_assessed_fees_at(cd) <= mob_fees_paid_so_far
                                    && (pt as i128) + (uit as i128) + (aet as i128) + (st as i128) <= 0
                                {
                                    let net_i = uit.saturating_add(aet).saturating_add(st);
                                    let cr = (-net_i).max(0).min(pt);
                                    mob_unused_credit_total = mob_unused_credit_total.saturating_add(cr);
                                    prin = 0; unpaid_int = 0; mob_at_end_int = 0; mob_at_end_rel = aert;
                                    next_bi = nbit; last_assessed = cd; mod_idx = mit; mod_hist = mht;
                                    paid_early = true; adj_idx = ait;
                                    mob_ob_cell.set(0);
                                } else if input.interest_adjustment_credit_to_principal && pt < before_p {
                                    prin = pt; unpaid_int = uit; mob_at_end_int = aet; mob_at_end_rel = aert;
                                    next_bi = nbit; last_assessed = lat; mod_idx = mit; mod_hist = mht;
                                    paid_early = pet; adj_idx = ait;
                                } else {
                                    mob_ob_cell.set(saved_ob);
                                }
                            } else {
                                mob_ob_cell.set(saved_ob);
                            }
                        }
                    }
                    if let Err(e) = advance_mob(
                        eff,
                        &mut prin,
                        &mut unpaid_int,
                        &mut mob_at_end_int,
                        &mut mob_at_end_rel,
                        &mut next_bi,
                        &mut last_assessed,
                        &mut mod_idx,
                        &mut mod_hist,
                        &mut paid_early,
                        &bill_rem,
                    ) {
                        return (false, e);
                    }
                    while adj_idx < int_adjs.len() && int_adjs[adj_idx].0 <= eff {
                        let adj_d = int_adjs[adj_idx].0;
                        unpaid_int = unpaid_int.saturating_add(int_adjs[adj_idx].2);
                        if input.interest_adjustment_credit_to_principal && unpaid_int < 0 {
                            let spill = (-unpaid_int).min(prin);
                            if spill > 0 {
                                let bp = prin;
                                let oob = mob_ob_cell.get();
                                prin -= spill;
                                unpaid_int += spill;
                                let nob = oob.min(prin);
                                mob_ob_cell.set(nob);
                                push_ob_delta(&mut mod_hist, adj_d, bp, prin, oob, nob, mob_extra_by_days_default);
                            }
                        }
                        adj_idx += 1;
                    }
                    if !paid_early
                        && mob_close_dates.binary_search(&eff).is_ok()
                        && mob_assessed_fees_at(eff) <= mob_fees_paid_so_far
                    {
                        let st = if prin > 0 && eff > last_assessed {
                            let hu = next_bi < bill_due_dates.len()
                                && eff < bill_due_dates[next_bi]
                                && !freq_forced_by_days.contains(&next_bi);
                            calc_stub(last_assessed, eff, mob_basis(prin, next_bi), &mod_hist, hu, wps_for_bi(last_assessed, eff, next_bi)).unwrap_or(0)
                        } else {
                            0
                        };
                        if (prin as i128) + (unpaid_int as i128) + (mob_at_end_int as i128) + (st as i128) <= 0 {
                            let net_i = unpaid_int.saturating_add(mob_at_end_int).saturating_add(st);
                            let cr = (-net_i).max(0).min(prin);
                            mob_unused_credit_total = mob_unused_credit_total.saturating_add(cr);
                            prin = 0; unpaid_int = 0; mob_at_end_int = 0; last_assessed = eff;
                            paid_early = true;
                        }
                    }
                    mob_fees_paid_so_far = mob_fees_paid_so_far.saturating_add(t.allocated_fees_cents);
                    if last_mob_applied_dep_id == Some(t.deposit_id.as_str()) && s.origination_fee_rebate_cents > 0 {
                        let off_p = s.origination_fee_rebate_cents.min(prin);
                        prin -= off_p;
                        let r_left = s.origination_fee_rebate_cents - off_p;
                        if r_left > 0 && unpaid_int > 0 {
                            unpaid_int -= r_left.min(unpaid_int);
                        }
                    }

                    let dep_ref = dep_meta.get(t.deposit_id.as_str()).copied();
                    let is_po = dep_ref.is_some_and(|d| d.apply_to.len() == 1 && d.apply_to[0] == "PRINCIPAL");
                    let dep_split_by_days = dep_ref
                        .and_then(|d| d.extra_principal_rule)
                        .map(|r| r == PartialMonthMode::ByDays)
                        .unwrap_or(mob_extra_by_days_default);
                    let mut unused_credit_this_dep = 0i64;
                    let mut early_int_paid = 0i64;
                    let mut early_prin_paid = 0i64;
                    // After the last due date every payment that can reach interest or principal charges the days since then first (#141, #145 Small #22).
                    let after_last_due = next_bi >= bill_due_dates.len();
                    let dep_order = dep_ref
                        .map(|d| crate::servicing::payment_order(input, d))
                        .unwrap_or_else(|| vec!["FEES".into(), "INTEREST".into(), "PRINCIPAL".into()]);
                    let dep_pays_int_or_prin = dep_order.iter().any(|b| b == "INTEREST" || b == "PRINCIPAL");
                    if (!is_po || (after_last_due && dep_pays_int_or_prin)) && !paid_early && prin > 0 {
                        let has_upcoming = next_bi < bill_due_dates.len()
                            && eff < bill_due_dates[next_bi]
                            && !freq_forced_by_days.contains(&next_bi);
                        let stub_preview = if eff > last_assessed {
                            match calc_stub(last_assessed, eff, mob_basis(prin, next_bi), &mod_hist, has_upcoming, wps_for_bi(last_assessed, eff, next_bi)) {
                                Ok(v) => v,
                                Err(_) => return (false, "Overflow computing MONTHLY_ON_BALANCE partial payoff stub.".into()),
                            }
                        } else if input.credit_unused_days_on_payoff && eff < last_assessed {
                            let cbi = bill_due_dates.iter().position(|&d| d == last_assessed).unwrap_or(next_bi);
                            match calc_stub(eff, last_assessed, mob_basis(prin, next_bi), &mod_hist, false, wps_for_bi(eff, last_assessed, cbi)) {
                                Ok(v) => -v,
                                Err(_) => return (false, "Overflow computing MONTHLY_ON_BALANCE unused-day credit.".into()),
                            }
                        } else {
                            0
                        };
                        let net_cash = t.net_applied_cents + t.unallocated_excess_cents;
                        let quote_int = unpaid_int + mob_at_end_int + stub_preview;
                        let eff_prin = if quote_int < 0 {
                            (prin + quote_int).max(0)
                        } else {
                            prin
                        };
                        let need = t.allocated_fees_cents + quote_int.max(0) + eff_prin;
                        let pays = |part: &str| dep_order.iter().any(|b| b == part);
                        let pays_all = pays("PRINCIPAL")
                            && (pays("INTEREST") || quote_int <= 0)
                            && (pays("FEES") || t.allocated_fees_cents == 0);
                        let clears_principal = crate::servicing::cash_to_clear_principal(
                            &dep_order,
                            t.allocated_fees_cents,
                            unpaid_int,
                            prin,
                        );
                        let mut settled_or_near = false;
                        if pays_all && net_cash >= need {
                            if stub_preview > 0 {
                                unpaid_int += stub_preview;
                            } else if stub_preview < 0 {
                                let credit = -stub_preview;
                                mob_unused_credit_total += credit;
                                let off_unpaid = credit.min(unpaid_int.max(0));
                                unpaid_int -= off_unpaid;
                                unused_credit_this_dep = credit - off_unpaid;
                            }
                            if mob_at_end_int > 0 {
                                unpaid_int += mob_at_end_int;
                                mob_at_end_int = 0;
                                mob_at_end_rel = true;
                            }
                            if unpaid_int < 0 {
                                let extra_cr = (-unpaid_int).min((prin - unused_credit_this_dep).max(0));
                                mob_unused_credit_total += extra_cr;
                                unused_credit_this_dep += extra_cr;
                                unpaid_int = 0;
                            }
                            last_assessed = eff;
                            paid_early = true;
                            settled_or_near = true;
                        } else if (after_last_due && dep_pays_int_or_prin)
                            || clears_principal.is_some_and(|cash| net_cash >= cash)
                        {
                            if stub_preview > 0 {
                                unpaid_int += stub_preview;
                            }
                            last_assessed = eff;
                            settled_or_near = true;
                        }
                        let int_pos = dep_order.iter().position(|b| b == "INTEREST");
                        let fees_before_int = int_pos
                            .is_some_and(|ip| dep_order[..ip].iter().any(|b| b == "FEES"));
                        let can_reach_interest =
                            int_pos.is_some() && (!fees_before_int || net_cash > t.allocated_fees_cents);
                        if !settled_or_near && can_reach_interest {
                            let active_freq_at_eff = input
                                .changes
                                .iter()
                                .filter_map(|ch| match ch {
                                    ServicingChange::Frequency {
                                        effective_date,
                                        entered_date,
                                        payment_frequency,
                                        ..
                                    } if is_known(entered_date) => {
                                        Ymd::parse(effective_date)
                                            .filter(|&fd| fd <= eff)
                                            .map(|fd| (fd, *payment_frequency))
                                    }
                                    _ => None,
                                })
                                .max_by_key(|&(fd, _)| fd)
                                .map(|(_, pf)| pf)
                                .unwrap_or(input.payment_frequency);
                            let dep_win = dep_ref
                                .and_then(|d| d.early_payment_window_days)
                                .or(input.early_payment_window_days)
                                .unwrap_or_else(|| active_freq_at_eff.default_early_payment_window_days());
                            let early_win_bi = |bi: usize| -> bool {
                                bi < bill_due_dates.len()
                                    && dep_win > 0
                                    && {
                                        let de = eff.days_between(bill_due_dates[bi]);
                                        de > 0 && de <= dep_win as i64
                                    }
                            };
                            let to_principal = match dep_ref.and_then(|d| d.excess_to) {
                                Some(crate::servicing::DepositExcessPolicy::Principal) => true,
                                Some(crate::servicing::DepositExcessPolicy::NextBills) => false,
                                None => input.convert_excess_to_principal,
                            };
                            let in_early_win = early_win_bi(next_bi);
                            if in_early_win {
                                let has_unpaid_past = bill_rem
                                    .iter()
                                    .zip(bill_due_dates.iter())
                                    .any(|(&r, &dy)| dy <= eff && r > 0);
                                let mut budget_left = net_cash;
                                let mut step_fees_rem = t.allocated_fees_cents;
                                let mut do_multi_early = false;
                                let mut first_step_bi: Option<usize> = None;
                                let is_due = |bill_no: u32| {
                                    report
                                        .bills
                                        .iter()
                                        .position(|b| b.bill_no == bill_no)
                                        .is_some_and(|i| bill_due_dates[i] <= eff)
                                };
                                let fees_of = |due_only: bool| -> i64 {
                                    t.bill_allocations
                                        .iter()
                                        .filter(|ba| !due_only || is_due(ba.bill_no))
                                        .map(|ba| ba.allocated_fees_cents)
                                        .sum()
                                };
                                if unpaid_int > 0 || has_unpaid_past {
                                    let due: i64 = bill_rem
                                        .iter()
                                        .zip(bill_due_dates.iter())
                                        .filter(|&(_, &dy)| dy <= eff)
                                        .map(|(&r, _)| r.max(0))
                                        .sum();
                                    let need_cu = crate::servicing::cash_to_catch_up(
                                        &dep_order,
                                        t.allocated_fees_cents,
                                        fees_of(false),
                                        unpaid_int,
                                        due - fees_of(true),
                                        input,
                                    );
                                    if let Some(n) = need_cu.filter(|&n| net_cash > n && !to_principal) {
                                        let i_pay = unpaid_int.max(0);
                                        let p_pay = (n - step_fees_rem - i_pay).max(0).min(prin);
                                        step_fees_rem = 0;
                                        early_int_paid += i_pay;
                                        early_prin_paid += p_pay;
                                        unpaid_int -= i_pay;
                                        let bp = prin;
                                        let oob = mob_ob_cell.get();
                                        prin -= p_pay;
                                        let nob = (oob - p_pay).max(0).min(prin);
                                        mob_ob_cell.set(nob);
                                        if p_pay > 0 {
                                            push_ob_delta(&mut mod_hist, eff, bp, prin, oob, nob, dep_split_by_days);
                                        }
                                        budget_left -= n;
                                        do_multi_early = true;
                                    }
                                } else {
                                    let bi = next_bi;
                                    next_bi += 1;
                                    if let Err(e) = assess_bill(
                                        bi,
                                        prin,
                                        bill_rem[bi],
                                        &mut unpaid_int,
                                        &mut mob_at_end_int,
                                        &mut mob_at_end_rel,
                                        &mut last_assessed,
                                        &mod_hist,
                                    ) {
                                        return (false, e);
                                    }
                                    first_step_bi = Some(bi);
                                    do_multi_early = !to_principal;
                                }
                                if do_multi_early && !to_principal {
                                    let max_steps = report.bills.len() + 2;
                                    for step in 0..max_steps {
                                        let bi_opt = if step == 0 {
                                            first_step_bi
                                        } else {
                                            if prin == 0 || !early_win_bi(next_bi) {
                                                break;
                                            }
                                            let bi = next_bi;
                                            next_bi += 1;
                                            if let Err(e) = assess_bill(
                                                bi,
                                                prin,
                                                bill_rem[bi],
                                                &mut unpaid_int,
                                                &mut mob_at_end_int,
                                                &mut mob_at_end_rel,
                                                &mut last_assessed,
                                                &mod_hist,
                                            ) {
                                                return (false, e);
                                            }
                                            Some(bi)
                                        };
                                        let Some(bi) = bi_opt else {
                                            continue;
                                        };
                                        if !early_win_bi(next_bi) {
                                            break;
                                        }
                                        let b = &report.bills[bi];
                                        let b_open_fee = if Ymd::parse(&b.open_date).is_some_and(|od| od <= eff) {
                                            (b.scheduled_fees_cents - b.paid_fees_cents).max(0)
                                        } else {
                                            0
                                        };
                                        let f_step = if step == 0 { step_fees_rem } else { 0 };
                                        let f_open = if step == 0 { fees_of(false) } else { 0 };
                                        let due_step = (bill_rem[bi] - b_open_fee).max(0);
                                        let Some(n) = crate::servicing::cash_to_catch_up(
                                            &dep_order,
                                            f_step,
                                            f_open,
                                            unpaid_int,
                                            due_step,
                                            input,
                                        ) else {
                                            break;
                                        };
                                        if budget_left <= n {
                                            break;
                                        }
                                        let i_pay = unpaid_int.max(0);
                                        let p_pay = (n - f_step - i_pay).max(0).min(prin);
                                        step_fees_rem = 0;
                                        early_int_paid += i_pay;
                                        early_prin_paid += p_pay;
                                        unpaid_int -= i_pay;
                                        let bp = prin;
                                        let oob = mob_ob_cell.get();
                                        prin -= p_pay;
                                        let nob = (oob - p_pay).max(0).min(prin);
                                        mob_ob_cell.set(nob);
                                        if p_pay > 0 {
                                            push_ob_delta(&mut mod_hist, eff, bp, prin, oob, nob, dep_split_by_days);
                                        }
                                        budget_left -= n;
                                    }
                                }
                            }
                        }
                    }

                    // Issue #74 & #150: When closing with an unused-day or excess interest credit, trace.allocated_interest_cents is offset by -unused_credit_this_dep
                    if prin > 0
                        && t.allocated_principal_cents - early_prin_paid == prin
                        && unpaid_int.saturating_add(mob_at_end_int) < 0
                        && t.allocated_interest_cents - early_int_paid >= 0
                        && unused_credit_this_dep == 0
                        && !(dep_order.len() == 1 && dep_order[0] == "PRINCIPAL")
                    {
                        return (
                            false,
                            format!(
                                "MONTHLY_ON_BALANCE deposit {} closed loan while dropping negative interest credit ({}¢).",
                                t.deposit_id,
                                unpaid_int.saturating_add(mob_at_end_int)
                            ),
                        );
                    }
                    let mob_int_pay = t.allocated_interest_cents - early_int_paid + unused_credit_this_dep;
                    let mob_avail_int = unpaid_int.max(0);
                    if mob_int_pay > mob_avail_int
                        && mob_at_end_int > 0
                        && t.allocated_principal_cents - early_prin_paid == prin
                        && mob_int_pay <= mob_avail_int.saturating_add(mob_at_end_int)
                    {
                        let from_at_end = mob_int_pay - mob_avail_int;
                        mob_at_end_int -= from_at_end;
                        unpaid_int -= mob_avail_int;
                    } else {
                        unpaid_int -= mob_int_pay;
                    }
                    let rest_prin = t.allocated_principal_cents - early_prin_paid;
                    let bp = prin;
                    let oob = mob_ob_cell.get();
                    prin -= rest_prin;
                    if rest_prin > 0 {
                        let nob = if mob_due_date_mode {
                            if is_po {
                                oob.min(prin)
                            } else {
                                (oob - rest_prin).max(0).min(prin)
                            }
                        } else {
                            oob
                        };
                        mob_ob_cell.set(nob);
                        push_ob_delta(&mut mod_hist, eff, bp, prin, oob, nob, dep_split_by_days);
                    }
                    if prin < 0
                        || (unpaid_int < 0
                            && !input.interest_adjustments.iter().any(|a| a.amount_cents < 0)
                            && !input.opening.as_ref().is_some_and(|o| o.unpaid_interest_cents < 0))
                    {
                        return (
                            false,
                            format!(
                                "MONTHLY_ON_BALANCE deposit {} over-allocated principal/interest (prin={}, unpaidInt={}).",
                                t.deposit_id, prin, unpaid_int
                            ),
                        );
                    }
                    let rem_before = bill_rem.clone();
                    for ba in &t.bill_allocations {
                        if let Some(pos) = report.bills.iter().position(|b| b.bill_no == ba.bill_no) {
                            bill_rem[pos] = ba.bill_remaining_after_cents;
                        }
                    }
                    // A late fee taken out of a payment does not leave the bill open (#66, #122, #123).
                    let dep_is_fees_only = input
                        .deposits
                        .iter()
                        .find(|d| d.id == t.deposit_id)
                        .is_some_and(crate::servicing::fees_only);
                    let per_term_fees: i64 = t
                        .bill_allocations
                        .iter()
                        .map(|ba| ba.allocated_fees_cents)
                        .sum();
                    let mut fee_gap = if input.fees_count_toward_delinquency || dep_is_fees_only {
                        0
                    } else {
                        (t.allocated_fees_cents - per_term_fees).max(0)
                    };
                    let past_before: i64 = rem_before
                        .iter()
                        .zip(bill_due_dates.iter())
                        .filter(|&(_, &d)| d <= eff)
                        .map(|(&r, _)| r.max(0))
                        .sum();
                    let cash_after_due = t.net_applied_cents + t.unallocated_excess_cents - past_before;
                    for (i, &due) in bill_due_dates.iter().enumerate().take(bill_rem.len()) {
                        if fee_gap <= 0 {
                            break;
                        }
                        let take = fee_gap.min(bill_rem[i].max(0));
                        if due <= eff {
                            bill_rem[i] -= take;
                            fee_gap -= take;
                        } else if rem_before[i] > 0 {
                            if cash_after_due >= rem_before[i] {
                                bill_rem[i] -= take;
                            }
                            break;
                        }
                    }
                    if prin == 0 && unpaid_int <= 0 && mob_at_end_int == 0 {
                        paid_early = true;
                    }
                }

                while mob_cd_idx < mob_close_dates.len() && mob_close_dates[mob_cd_idx] <= snapshot {
                    let cd = mob_close_dates[mob_cd_idx];
                    mob_cd_idx += 1;
                    if !paid_early {
                        let (mut pt, mut uit, mut aet, mut aert, mut nbit, mut lat, mut mit, mut mht, mut pet, mut ait) =
                            (prin, unpaid_int, mob_at_end_int, mob_at_end_rel, next_bi, last_assessed, mod_idx, mod_hist.clone(), paid_early, adj_idx);
                        let saved_ob = mob_ob_cell.get();
                        if advance_mob(cd, &mut pt, &mut uit, &mut aet, &mut aert, &mut nbit, &mut lat, &mut mit, &mut mht, &mut pet, &bill_rem).is_ok() {
                            let before_p = pt;
                            while ait < int_adjs.len() && int_adjs[ait].0 <= cd {
                                let adj_d = int_adjs[ait].0;
                                uit = uit.saturating_add(int_adjs[ait].2);
                                if input.interest_adjustment_credit_to_principal && uit < 0 {
                                    let spill = (-uit).min(pt);
                                    if spill > 0 {
                                        let bp = pt;
                                        let oob = mob_ob_cell.get();
                                        pt -= spill;
                                        uit += spill;
                                        let nob = oob.min(pt);
                                        mob_ob_cell.set(nob);
                                        push_ob_delta(&mut mht, adj_d, bp, pt, oob, nob, mob_extra_by_days_default);
                                    }
                                }
                                ait += 1;
                            }
                            let st = if !pet && pt > 0 && cd > lat {
                                let hu = nbit < bill_due_dates.len()
                                    && cd < bill_due_dates[nbit]
                                    && !freq_forced_by_days.contains(&nbit);
                                calc_stub(lat, cd, mob_basis(pt, nbit), &mht, hu, wps_for_bi(lat, cd, nbit)).unwrap_or(0)
                            } else {
                                0
                            };
                            if mob_assessed_fees_at(cd) <= mob_fees_paid_so_far
                                && (pt as i128) + (uit as i128) + (aet as i128) + (st as i128) <= 0
                            {
                                let net_i = uit.saturating_add(aet).saturating_add(st);
                                let cr = (-net_i).max(0).min(pt);
                                mob_unused_credit_total = mob_unused_credit_total.saturating_add(cr);
                                prin = 0; unpaid_int = 0; mob_at_end_int = 0; mob_at_end_rel = aert;
                                next_bi = nbit; last_assessed = cd; mod_idx = mit; mod_hist = mht;
                                paid_early = true; adj_idx = ait;
                                mob_ob_cell.set(0);
                            } else if input.interest_adjustment_credit_to_principal && pt < before_p {
                                prin = pt; unpaid_int = uit; mob_at_end_int = aet; mob_at_end_rel = aert;
                                next_bi = nbit; last_assessed = lat; mod_idx = mit; mod_hist = mht;
                                paid_early = pet; adj_idx = ait;
                            } else {
                                mob_ob_cell.set(saved_ob);
                            }
                        } else {
                            mob_ob_cell.set(saved_ob);
                        }
                    }
                }
                if let Err(e) = advance_mob(
                    snapshot,
                    &mut prin,
                    &mut unpaid_int,
                    &mut mob_at_end_int,
                    &mut mob_at_end_rel,
                    &mut next_bi,
                    &mut last_assessed,
                    &mut mod_idx,
                    &mut mod_hist,
                    &mut paid_early,
                    &bill_rem,
                ) {
                    return (false, e);
                }
                while adj_idx < int_adjs.len() && int_adjs[adj_idx].0 <= snapshot {
                    let adj_d = int_adjs[adj_idx].0;
                    unpaid_int = unpaid_int.saturating_add(int_adjs[adj_idx].2);
                    if input.interest_adjustment_credit_to_principal && unpaid_int < 0 {
                        let spill = (-unpaid_int).min(prin);
                        if spill > 0 {
                            let bp = prin;
                            let oob = mob_ob_cell.get();
                            prin -= spill;
                            unpaid_int += spill;
                            let nob = oob.min(prin);
                            mob_ob_cell.set(nob);
                            push_ob_delta(&mut mod_hist, adj_d, bp, prin, oob, nob, mob_extra_by_days_default);
                        }
                    }
                    adj_idx += 1;
                }
                if !paid_early && prin > 0 {
                    if snapshot > last_assessed {
                        let has_upcoming = next_bi < bill_due_dates.len()
                            && snapshot < bill_due_dates[next_bi]
                            && !freq_forced_by_days.contains(&next_bi);
                        match calc_stub(last_assessed, snapshot, mob_basis(prin, next_bi), &mod_hist, has_upcoming, wps_for_bi(last_assessed, snapshot, next_bi)) {
                            Ok(stub) => unpaid_int = unpaid_int.saturating_add(stub),
                            Err(e) => return (false, e),
                        }
                    } else if input.credit_unused_days_on_payoff && snapshot < last_assessed {
                        let cbi = bill_due_dates.iter().position(|&d| d == last_assessed).unwrap_or(next_bi);
                        match calc_stub(snapshot, last_assessed, mob_basis(prin, next_bi), &mod_hist, false, wps_for_bi(snapshot, last_assessed, cbi)) {
                            Ok(credit) => mob_unused_credit_total += credit,
                            Err(e) => return (false, e),
                        }
                    }
                }
                if mob_at_end_int > 0 {
                    unpaid_int = unpaid_int.saturating_add(mob_at_end_int);
                }
                if !paid_early && prin > 0 && unpaid_int < 0 {
                    let open_cr = (-unpaid_int).min(prin);
                    mob_unused_credit_total += open_cr;
                }

                let eff_unpaid_int = unpaid_int.max(0);
                let raw_payoff = prin
                    .checked_add(eff_unpaid_int)
                    .and_then(|v| v.checked_add(s.unpaid_fees_cents));
                let expected_payoff = if !paid_early && prin > 0 && mob_unused_credit_total > 0 {
                    raw_payoff.map(|v| (v - mob_unused_credit_total).max(s.unpaid_fees_cents))
                } else {
                    raw_payoff
                }
                .map(|v| {
                    if !report.highlights.is_paid_in_full {
                        (v - s.origination_fee_rebate_cents).max(0)
                    } else {
                        v
                    }
                });
                let mut trace_overpayment = 0i64;
                for t in report.deposit_traces.iter().filter(|t| t.active && t.applied_as_of_snapshot) {
                    match trace_overpayment.checked_add(t.unallocated_excess_cents) {
                        Some(v) => trace_overpayment = v,
                        None => return (false, "Overflow summing MONTHLY_ON_BALANCE trace excess.".into()),
                    }
                }
                if prin != s.remaining_principal_cents
                    || eff_unpaid_int != s.accrued_interest_to_snapshot_cents
                    || mob_unused_credit_total != s.unused_interest_credit_cents
                    || expected_payoff != Some(s.payoff_quote_cents)
                    || trace_overpayment != s.unallocated_overpayment_cents
                    || report.highlights.overpayment_cents != s.unallocated_overpayment_cents
                {
                    return (
                        false,
                        format!(
                            "MONTHLY_ON_BALANCE ledger mismatch: expected(prin={}, unpaidInt={}, credit={}, payoff={:?}, overpay={}) != summary(prin={}, unpaidInt={}, credit={}, payoff={}, overpay={}).",
                            prin,
                            eff_unpaid_int,
                            mob_unused_credit_total,
                            expected_payoff,
                            trace_overpayment,
                            s.remaining_principal_cents,
                            s.accrued_interest_to_snapshot_cents,
                            s.unused_interest_credit_cents,
                            s.payoff_quote_cents,
                            s.unallocated_overpayment_cents
                        ),
                    );
                }
                (
                    true,
                    format!(
                        "Independently reconciled MONTHLY_ON_BALANCE payoff ({}¢ = {}¢ principal + {}¢ unpaid interest + {}¢ unpaid fees) with 0¢ drift.",
                        s.payoff_quote_cents, s.remaining_principal_cents, s.accrued_interest_to_snapshot_cents, s.unpaid_fees_cents
                    ),
                )
            } else {
                let reason = if has_forgive {
                    "MOB_FORGIVE"
                } else if has_cap_sa_or_mod {
                    "MOB_MODIFY"
                } else if has_forward_cash_refund_mob {
                    "MOB_FORWARD_CASH_REFUND"
                } else {
                    "MOB_SMALL_BALANCE_WRITEOFF"
                };
                if has_forward_cash_refund_mob && !has_forgive && !has_cap_sa_or_mod && s.written_off_small_balance_cents == 0 {
                    verify_forward_cash_refund_conservation(input, report)
                } else {
                    skipped_checks.push(format!("INV_PAYOFF_IDENTITY:independent_recompute({})", reason));
                    (
                        true,
                        format!(
                            "Verified MONTHLY_ON_BALANCE payoff identity ({}¢ = {}¢ principal + {}¢ unpaid interest + {}¢ unpaid fees).",
                            s.payoff_quote_cents, s.remaining_principal_cents, s.accrued_interest_to_snapshot_cents, s.unpaid_fees_cents
                        ),
                    )
                }
            }
        }
        BillingModel::Amortized => {
            // If paid off early on a payment date (#30), forgiven (#40), or small-balance written off (#36),
            // verify the zero-payoff closure & exact trace overpayment conservation.
            if report.highlights.is_paid_in_full
                && (report.highlights.paid_off_date.is_some() || has_forgive || s.written_off_small_balance_cents > 0)
            {
                let mut trace_overpayment = 0i64;
                for t in report.deposit_traces.iter().filter(|t| t.active && t.applied_as_of_snapshot) {
                    match trace_overpayment.checked_add(t.unallocated_excess_cents) {
                        Some(v) => trace_overpayment = v,
                        None => return (false, "Overflow summing trace unallocated excess.".into()),
                    }
                }
                if s.remaining_principal_cents != 0
                    || s.accrued_interest_to_snapshot_cents != 0
                    || s.payoff_quote_cents != 0
                    || trace_overpayment > s.unallocated_overpayment_cents
                    || report.highlights.overpayment_cents != s.unallocated_overpayment_cents
                {
                    return (
                        false,
                        format!(
                            "Paid-off amortized loan consistency failed: prin={}, unpaidInt={}, payoff={}, overpay={}.",
                            s.remaining_principal_cents,
                            s.accrued_interest_to_snapshot_cents,
                            s.payoff_quote_cents,
                            s.unallocated_overpayment_cents
                        ),
                    );
                }
                // #156: On simple paid-off AMORTIZED loans with non-positive interestAdjustments,
                // verify total P&I collected did not exceed contractual P&I minus the credit!
                if input.changes.is_empty()
                    && input.opening.is_none()
                    && input.interest_only_periods == 0
                    && s.written_off_small_balance_cents == 0
                    && s.origination_fee_rebate_cents == 0
                    && s.total_refunded_cents == 0
                    && !report.warnings.iter().any(|w| {
                        w.code == "INTEREST_CREDIT_EXCEEDS_BALANCE"
                            || w.code == "POST_PAYOFF_INTEREST_CREDIT"
                    })
                {
                    if let Some(po_d) = report.highlights.paid_off_date.as_deref().and_then(Ymd::parse) {
                        let adjs_le: Vec<i64> = input
                            .interest_adjustments
                            .iter()
                            .filter(|a| is_known(&a.entered_date) && Ymd::parse(&a.effective_date).is_some_and(|d| d <= po_d))
                            .map(|a| a.amount_cents)
                            .collect();
                        if !adjs_le.is_empty() && adjs_le.iter().all(|&c| c <= 0) {
                            let net_adj: i64 = adjs_le.iter().copied().fold(0i64, i64::saturating_add);
                            if net_adj < 0 {
                                let bal_mod_sum: i64 = input
                                    .balance_modifications
                                    .iter()
                                    .filter(|bm| is_known(&bm.entered_date) && Ymd::parse(&bm.effective_date).is_some_and(|d| d <= po_d))
                                    .map(|bm| bm.amount_cents)
                                    .fold(0i64, i64::saturating_add);
                                let credit_shifted_on_bills: i64 = report
                                    .bills
                                    .iter()
                                    .filter(|b| Ymd::parse(&b.due_date).is_some_and(|d| d <= po_d))
                                    .map(|b| {
                                        let raw_prin = (b.opening_balance_cents.saturating_add(b.balance_mod_cents) - b.closing_balance_cents).max(0);
                                        let fee_trimmed = if !input.fees_count_toward_delinquency
                                            && b.total_due_cents > 0
                                            && b.scheduled_fees_cents > 0
                                            && b.scheduled_fees_cents
                                                .saturating_add(b.scheduled_interest_cents)
                                                .saturating_add(b.scheduled_principal_cents)
                                                == b.total_due_cents
                                        {
                                            b.scheduled_fees_cents.min(raw_prin)
                                        } else {
                                            0
                                        };
                                        let orig_prin = raw_prin.saturating_sub(fee_trimmed);
                                        (b.scheduled_principal_cents - orig_prin).max(0)
                                    })
                                    .fold(0i64, i64::saturating_add);
                                let billed_int: i64 = report
                                    .bills
                                    .iter()
                                    .filter(|b| Ymd::parse(&b.due_date).is_some_and(|d| d <= po_d))
                                    .map(|b| b.scheduled_interest_cents)
                                    .fold(0i64, i64::saturating_add)
                                    .saturating_add(credit_shifted_on_bills);
                                let accrual_line_stub: i64 = report
                                    .accrual_lines
                                    .iter()
                                    .filter(|l| l.note.as_deref() == Some("Amortized stub accrual"))
                                    .map(|l| l.interest_cents)
                                    .fold(0i64, i64::saturating_add);
                                let last_due_opt = report
                                    .bills
                                    .iter()
                                    .enumerate()
                                    .rev()
                                    .find(|(_, b)| Ymd::parse(&b.due_date).is_some_and(|d| d <= po_d));
                                let anchor_start = last_due_opt
                                    .and_then(|(_, b)| Ymd::parse(&b.due_date))
                                    .unwrap_or(start);
                                let next_idx = last_due_opt.map_or(0, |(i, _)| i + 1);
                                let stub_basis = report
                                    .bills
                                    .get(next_idx)
                                    .map(|b| b.opening_balance_cents)
                                    .unwrap_or_else(|| input.principal_cents.saturating_add(bal_mod_sum).max(0));
                                let computed_stub_int = if po_d > anchor_start && stub_basis > 0 {
                                    accrue_across_rates_and_anchors(
                                        stub_basis,
                                        anchor_start,
                                        po_d,
                                        effective_base_rate_m,
                                        &rate_overrides_m,
                                        input.convention,
                                        input.rounding_mode,
                                        effective_anchor_opt,
                                        &anchor_schedule,
                                        ppy,
                                        None,
                                        None,
                                    )
                                    .map(|(v, _)| v)
                                    .unwrap_or(0)
                                } else {
                                    0
                                };
                                let stub_int = accrual_line_stub.max(computed_stub_int);
                                let max_pi = input
                                    .principal_cents
                                    .saturating_add(bal_mod_sum)
                                    .saturating_add(billed_int)
                                    .saturating_add(stub_int)
                                    .saturating_add(net_adj)
                                    .max(0);
                                let actual_pi = s.total_paid_principal_cents.saturating_add(s.total_paid_interest_cents);
                                if actual_pi > max_pi {
                                    return (
                                        false,
                                        format!(
                                            "Paid-off AMORTIZED loan dropped interest credit: collected P+I {}¢ > max {}¢ (netAdj={}¢).",
                                            actual_pi, max_pi, net_adj
                                        ),
                                    );
                                }
                            }
                        }
                    }
                }
                return (
                    true,
                    format!(
                        "Verified settled Amortized loan (paidOffDate={:?}, forgiven={}¢, writeOff={}¢) with 0¢ remaining payoff.",
                        report.highlights.paid_off_date, s.total_forgiven_cents, s.written_off_small_balance_cents
                    ),
                );
            }

            let has_forward_cash_refund_amort = input.deposits.iter().any(|d| {
                if !d.active {
                    return false;
                }
                let Some(deff) = Ymd::parse(&d.effective_date) else { return false; };
                if d.is_adhoc_refund && deff <= snapshot {
                    return true;
                }
                d.refunds.iter().any(|r| {
                    is_known(&r.entered_date)
                        && r.mode == crate::servicing::RefundMode::CashRefund
                        && Ymd::parse(&r.effective_date).is_some_and(|rd| rd > deff && rd <= snapshot)
                })
            });
            if has_forward_cash_refund_amort
                && !has_forgive
                && !has_cap_sa_or_mod
                && s.written_off_small_balance_cents == 0
            {
                return verify_forward_cash_refund_conservation(input, report);
            }
            let amort_skip_reason: Option<&str> = if has_forgive {
                Some("AMORTIZED_FORGIVE")
            } else if has_cap_sa_or_mod {
                Some("AMORTIZED_MODIFY")
            } else if has_forward_cash_refund_amort {
                Some("AMORTIZED_FORWARD_CASH_REFUND")
            } else if input.opening.is_some() {
                Some("AMORTIZED_OPENING")
            } else if !input.interest_adjustments.is_empty() {
                Some("AMORTIZED_INTEREST_ADJUSTMENT")
            } else if input.changes.iter().any(|c| matches!(c, ServicingChange::ReAge { .. })) {
                Some("AMORTIZED_RE_AGE")
            } else if report.accrual_lines.iter().any(|l| {
                matches!(
                    l.note.as_deref(),
                    Some("Amortized post-near-payoff accrual" | "Amortized near-payoff settlement")
                )
            }) {
                Some("AMORTIZED_NEAR_PAYOFF")
            } else if s.remaining_principal_cents > 0
                && s.remaining_principal_cents < report.bills.last().map(|b| b.opening_balance_cents).unwrap_or(0)
                && report.deposit_traces.iter().any(|t| t.allocated_principal_cents >= report.summary.regular_payment_cents * 2)
            {
                Some("AMORTIZED_LARGE_PREPAY")
            } else {
                None
            };
            if let Some(reason) = amort_skip_reason {
                // Issue #150 & #156: Independently verify interest credit conservation on open AMORTIZED loans
                // with interestAdjustments so dropped-credit regressions cannot slip past the fast skip.
                if reason == "AMORTIZED_INTEREST_ADJUSTMENT"
                    && input.rate_overrides.is_empty()
                    && input.changes.is_empty()
                    && input.opening.is_none()
                    && input.interest_only_periods == 0
                {
                    let adjs_le: Vec<(Ymd, i64)> = input
                        .interest_adjustments
                        .iter()
                        .filter_map(|a| {
                            if !is_known(&a.entered_date) {
                                return None;
                            }
                            let d = Ymd::parse(&a.effective_date)?;
                            (d <= snapshot).then_some((d, a.amount_cents))
                        })
                        .collect();
                    let net_adj: i64 = adjs_le.iter().map(|&(_, c)| c).fold(0i64, i64::saturating_add);
                    let all_non_pos = adjs_le.iter().all(|&(_, c)| c <= 0);
                    let bal_mod_sum: i64 = input
                        .balance_modifications
                        .iter()
                        .filter(|bm| is_known(&bm.entered_date) && Ymd::parse(&bm.effective_date).is_some_and(|d| d <= snapshot))
                        .map(|bm| bm.amount_cents)
                        .fold(0i64, i64::saturating_add);
                    if !input.interest_adjustment_credit_to_principal
                        && input.deposits.iter().all(|d| !d.active)
                        && input.balance_modifications.is_empty()
                    {
                        let billed_int: i64 = report
                            .bills
                            .iter()
                            .filter(|b| Ymd::parse(&b.due_date).is_some_and(|d| d <= snapshot))
                            .map(|b| b.scheduled_interest_cents)
                            .fold(0i64, i64::saturating_add);
                        let stub_int: i64 = report
                            .accrual_lines
                            .iter()
                            .filter(|l| l.note.as_deref() == Some("Amortized stub accrual"))
                            .map(|l| l.interest_cents)
                            .fold(0i64, i64::saturating_add);
                        let gross_int = billed_int.saturating_add(stub_int);
                        let net_signed = gross_int.saturating_add(net_adj);
                        let exp_unused = (-net_signed)
                            .max(0)
                            .min(s.remaining_principal_cents.saturating_add(s.set_aside_cents));
                        if s.unused_interest_credit_cents != exp_unused {
                            return (
                                false,
                                format!(
                                    "AMORTIZED unused interest credit mismatch: expected {}¢ (grossInt={}¢ + netAdj={}¢) != summary.unusedInterestCreditCents {}¢.",
                                    exp_unused, gross_int, net_adj, s.unused_interest_credit_cents
                                ),
                            );
                        }
                    } else if all_non_pos && net_adj < 0 && s.unearned_interest_paid_cents == 0 {
                        let expected_prin_raw = input
                            .principal_cents
                            .saturating_add(bal_mod_sum)
                            .saturating_sub(s.total_paid_principal_cents)
                            .max(0);
                        let billed_unpaid_int: i64 = report
                            .bills
                            .iter()
                            .filter(|b| Ymd::parse(&b.due_date).is_some_and(|d| d <= snapshot))
                            .map(|b| (b.scheduled_interest_cents - b.paid_interest_cents).max(0))
                            .fold(0i64, i64::saturating_add);
                        let stub_int: i64 = report
                            .accrual_lines
                            .iter()
                            .filter(|l| l.note.as_deref() == Some("Amortized stub accrual"))
                            .map(|l| l.interest_cents)
                            .fold(0i64, i64::saturating_add);
                        let credit_shifted_on_bills: i64 = report
                            .bills
                            .iter()
                            .filter(|b| b.total_paid_cents > 0)
                            .map(|b| {
                                let raw_prin = (b.opening_balance_cents.saturating_add(b.balance_mod_cents) - b.closing_balance_cents).max(0);
                                let fee_trimmed = if !input.fees_count_toward_delinquency
                                    && b.total_due_cents > 0
                                    && b.scheduled_fees_cents > 0
                                    && b.scheduled_fees_cents
                                        .saturating_add(b.scheduled_interest_cents)
                                        .saturating_add(b.scheduled_principal_cents)
                                        == b.total_due_cents
                                {
                                    b.scheduled_fees_cents.min(raw_prin)
                                } else {
                                    0
                                };
                                let orig_prin = raw_prin.saturating_sub(fee_trimmed);
                                (b.scheduled_principal_cents - orig_prin).max(0)
                            })
                            .fold(0i64, i64::saturating_add);
                        let future_prepaid_int: i64 = report
                            .bills
                            .iter()
                            .filter(|b| Ymd::parse(&b.due_date).is_some_and(|d| d > snapshot))
                            .map(|b| b.paid_interest_cents)
                            .fold(0i64, i64::saturating_add);
                        let net_stub_int = stub_int.saturating_sub(future_prepaid_int).max(0);
                        let gross_unpaid_int = billed_unpaid_int.saturating_add(net_stub_int);
                        let credit_applied_to_prin = expected_prin_raw.saturating_sub(s.remaining_principal_cents);
                        let credit_applied_to_int = gross_unpaid_int.saturating_sub(s.accrued_interest_to_snapshot_cents);
                        let total_credit_applied = credit_applied_to_prin
                            .saturating_add(credit_applied_to_int)
                            .saturating_add(credit_shifted_on_bills)
                            .saturating_add(s.unused_interest_credit_cents);
                        let expected_credit = (-net_adj).min(
                            expected_prin_raw
                                .saturating_add(credit_shifted_on_bills)
                                .saturating_add(gross_unpaid_int),
                        );
                        if total_credit_applied != expected_credit {
                            return (
                                false,
                                format!(
                                    "AMORTIZED interest credit conservation failed: applied {}¢ (prin={}¢ + int={}¢ + shifted={}¢ + unused={}¢) != expected {}¢ (netAdj={}¢).",
                                    total_credit_applied,
                                    credit_applied_to_prin,
                                    credit_applied_to_int,
                                    credit_shifted_on_bills,
                                    s.unused_interest_credit_cents,
                                    expected_credit,
                                    net_adj
                                ),
                            );
                        }
                        if input.interest_adjustment_credit_to_principal
                            && adjs_le.iter().all(|&(d, c)| c == 0 || d == snapshot)
                            && credit_applied_to_prin > 0
                            && s.accrued_interest_to_snapshot_cents != 0
                        {
                            return (
                                false,
                                format!(
                                    "AMORTIZED interestAdjustmentCreditToPrincipal spilled {}¢ to principal while {}¢ open interest remained on snapshot.",
                                    credit_applied_to_prin, s.accrued_interest_to_snapshot_cents
                                ),
                            );
                        }
                    }
                }
                // Payoff identity (step 2) and non-negative conservation already verified above.
                skipped_checks.push(format!("INV_PAYOFF_IDENTITY:independent_recompute({})", reason));
                return (
                    true,
                    format!(
                        "Verified Amortized payoff identity ({}¢ = {}¢ principal + {}¢ unpaid interest + {}¢ unpaid fees).",
                        s.payoff_quote_cents, s.remaining_principal_cents, s.accrued_interest_to_snapshot_cents, s.unpaid_fees_cents
                    ),
                );
            }

            let mut bal_mods_all: Vec<(Ymd, i64)> = Vec::new();
            let mut mod_as_of_snapshot = 0i64;
            for bm in &input.balance_modifications {
                if !is_known(&bm.entered_date) {
                    continue;
                }
                let Some(d) = Ymd::parse(&bm.effective_date) else {
                    return (false, format!("Invalid balance mod date: {}", bm.effective_date));
                };
                if d <= snapshot {
                    bal_mods_all.push((d, bm.amount_cents));
                    match mod_as_of_snapshot.checked_add(bm.amount_cents) {
                        Some(v) => mod_as_of_snapshot = v,
                        None => return (false, "Overflow summing amortized balance mods as of snapshot.".into()),
                    }
                }
            }
            bal_mods_all.sort_by_key(|(d, _)| *d);
            let expected_prin_raw = input
                .principal_cents
                .checked_add(mod_as_of_snapshot)
                .and_then(|v| v.checked_sub(s.total_paid_principal_cents))
                .map(|v| v.max(0));
            let Some(rem_prin_raw) = expected_prin_raw else {
                return (false, "Overflow computing raw amortized remainingPrincipal.".into());
            };

            let mut unpaid_billed_interest = 0i64;
            let mut last_billed_due: Option<Ymd> = None;
            let mut last_billed_idx: Option<usize> = None;
            let mut deferred_at_last_billed = 0i64;
            let mut running_deferred = 0i64;
            let mut running_at_end = 0i64;
            let mut future_prepaid_int = 0i64;
            let mut future_prepaid_prin = 0i64;

            for (bi, b) in report.bills.iter().enumerate() {
                let (Some(ps), Some(due)) = (Ymd::parse(&b.period_start), Ymd::parse(&b.due_date)) else {
                    return (false, format!("Invalid dates on bill #{}", b.bill_no));
                };
                // Recompute exact period accrual across balance mods (#23: tracks carried interest on ANY bill!)
                // For skipped IO bills (#131), also include mid-period principal deposits matching `refresh_io_bills`.
                let is_skipped_io = bi >= onboarding_unpaid_count
                    && (bi - onboarding_unpaid_count) < input.interest_only_periods as usize
                    && bi + 1 < report.bills.len()
                    && b.total_due_cents == 0;
                let skipped_io_changes: Vec<(Ymd, i64)> = if is_skipped_io {
                    let mut v = bal_mods_all.clone();
                    for t in &report.deposit_traces {
                        if t.active && t.applied_as_of_snapshot && t.allocated_principal_cents > 0 {
                            if let Some(td) = Ymd::parse(&t.effective_date) {
                                if td > ps && td < due {
                                    v.push((td, -t.allocated_principal_cents));
                                }
                            }
                        }
                    }
                    v.sort_by_key(|(d, _)| *d);
                    v
                } else {
                    Vec::new()
                };
                let period_changes: &[(Ymd, i64)] = if is_skipped_io {
                    &skipped_io_changes
                } else {
                    &bal_mods_all
                };
                let is_last = bi + 1 == report.bills.len();
                let in_window = |&&(md, _): &&(Ymd, i64)| md >= ps && (md < due || (is_last && md == due));
                let period_mods: Vec<(Ymd, i64)> = bal_mods_all.iter().filter(in_window).copied().collect();
                // A bill rebuilt after a balance change has it in its opening balance already.
                let inside: i64 = crate::servicing::split_period_mods(&period_mods, b.balance_mod_cents)
                    .0
                    .iter()
                    .map(|m| m.1)
                    .sum();
                let mut seg_bal = (b.opening_balance_cents - inside).max(0);
                let mut seg_cursor = ps;
                let mut acc = 0i64;
                for &(md, amt) in period_changes.iter().filter(in_window) {
                    if md > seg_cursor {
                        if seg_bal > 0 {
                            let Ok((si, _)) = accrue_across_rates_and_anchors(
                                seg_bal,
                                seg_cursor,
                                md,
                                effective_base_rate_m,
                                &rate_overrides_m,
                                input.convention,
                                input.rounding_mode,
                                effective_anchor_opt,
                                &anchor_schedule,
                                ppy,
                                None,
                                None,
                            ) else {
                                return (false, "Overflow recomputing period interest.".into());
                            };
                            match acc.checked_add(si) {
                                Some(v) => acc = v,
                                None => return (false, "Overflow summing period interest.".into()),
                            }
                        }
                        seg_cursor = md;
                    }
                    seg_bal = seg_bal.saturating_add(amt).max(0);
                }
                if due > seg_cursor && seg_bal > 0 {
                    let Ok((ti, _)) = accrue_across_rates_and_anchors(
                        seg_bal,
                        seg_cursor,
                        due,
                        effective_base_rate_m,
                        &rate_overrides_m,
                        input.convention,
                        input.rounding_mode,
                        effective_anchor_opt,
                        &anchor_schedule,
                        ppy,
                        None,
                        None,
                    ) else {
                        return (false, "Overflow recomputing period tail interest.".into());
                    };
                    match acc.checked_add(ti) {
                        Some(v) => acc = v,
                        None => return (false, "Overflow summing period tail interest.".into()),
                    }
                }
                let total_available = match running_deferred.checked_add(acc) {
                    Some(v) => v,
                    None => return (false, "Overflow accumulating deferred interest.".into()),
                };
                // If bill was skipped with WAIVED rule, deferred & AT_END stay unchanged; AT_END tracks separately from IO clearing (#123).
                let is_skip_rule = |rule: crate::servicing::SkipInterestRule| {
                    b.total_due_cents == 0
                        && input.changes.iter().any(|c| match c {
                            ServicingChange::Skip {
                                id,
                                due_date,
                                interest,
                                ..
                            } if due_date == &b.due_date && *interest == rule => !report
                                .warnings
                                .iter()
                                .any(|w| w.code == "SKIP_ALREADY_PAID" && w.id.as_ref() == Some(id)),
                            _ => false,
                        })
                };
                let skip_waived = is_skip_rule(crate::servicing::SkipInterestRule::Waived);
                let skip_at_end = is_skip_rule(crate::servicing::SkipInterestRule::AtEnd);
                let is_io_here = bi >= onboarding_unpaid_count
                    && (bi - onboarding_unpaid_count) < input.interest_only_periods as usize
                    && bi + 1 < report.bills.len()
                    && b.total_due_cents > 0;
                if skip_waived {
                    // WAIVED: neither running_deferred nor running_at_end changes.
                } else if skip_at_end {
                    running_at_end = match running_at_end.checked_add(acc) {
                        Some(v) => v,
                        None => return (false, "Overflow accumulating AT_END skip interest.".into()),
                    };
                } else if bi + 1 == report.bills.len() {
                    running_deferred = 0;
                    running_at_end = 0;
                } else if is_io_here {
                    running_deferred = 0;
                } else if b.scheduled_interest_cents > total_available {
                    let from_end = (b.scheduled_interest_cents - total_available).min(running_at_end);
                    running_at_end -= from_end;
                    running_deferred = 0;
                } else {
                    running_deferred = total_available - b.scheduled_interest_cents;
                }

                if due <= snapshot {
                    let rem_int = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                    unpaid_billed_interest = match unpaid_billed_interest.checked_add(rem_int) {
                        Some(v) => v,
                        None => return (false, "Overflow summing unpaid billed interest.".into()),
                    };
                    last_billed_due = Some(due);
                    last_billed_idx = Some(bi);
                    deferred_at_last_billed = match running_deferred.checked_add(running_at_end) {
                        Some(v) => v,
                        None => return (false, "Overflow summing deferred and AT_END interest.".into()),
                    };
                } else {
                    future_prepaid_int = match future_prepaid_int.checked_add(b.paid_interest_cents) {
                        Some(v) => v,
                        None => return (false, "Overflow summing future prepaid interest.".into()),
                    };
                    if b.paid_interest_cents > 0 {
                        future_prepaid_prin = match future_prepaid_prin.checked_add(b.paid_principal_cents) {
                            Some(v) => v,
                            None => return (false, "Overflow summing future prepaid principal.".into()),
                        };
                    }
                }
            }

            let mut deferred_unpaid = deferred_at_last_billed;
            let mut remaining_future_prepaid = future_prepaid_int;
            // Reconcile AMORTIZED fee-pushed-out interest and IO-overpaid-reclassified credit (#119.2, #119.3).
            let total_bill_paid_int: i64 = report.bills.iter().map(|b| b.paid_interest_cents).sum();
            let net_bill_int_gap = total_bill_paid_int.saturating_sub(s.total_paid_interest_cents);
            if net_bill_int_gap > 0 {
                unpaid_billed_interest = match unpaid_billed_interest.checked_add(net_bill_int_gap) {
                    Some(v) => v,
                    None => return (false, "Overflow adding fee-pushed-out interest.".into()),
                };
            } else if net_bill_int_gap < 0 {
                remaining_future_prepaid = remaining_future_prepaid.saturating_add(-net_bill_int_gap);
            }
            if deferred_unpaid > 0 && remaining_future_prepaid > 0 {
                let offset = deferred_unpaid.min(remaining_future_prepaid);
                deferred_unpaid -= offset;
                remaining_future_prepaid -= offset;
            }
            unpaid_billed_interest = match unpaid_billed_interest.checked_add(deferred_unpaid) {
                Some(v) => v,
                None => return (false, "Overflow adding deferred interest.".into()),
            };

            let accrual_anchor = last_billed_due.unwrap_or(start);
            let next_bill_idx = last_billed_idx.map_or(0, |i| i + 1);
            // The balance changes since the last due date that are in the starting balance below already.
            let next_bill = report.bills.get(next_bill_idx).filter(|b| b.opening_balance_cents > 0);
            let prev_closing_fallback = if next_bill.is_none() {
                last_billed_idx
                    .filter(|&li| li + 1 < report.bills.len())
                    .and_then(|li| report.bills.get(li))
                    .filter(|b| b.closing_balance_cents > 0)
                    .map(|b| b.closing_balance_cents)
            } else {
                None
            };
            let include_anchor_mod = next_bill.is_some() || prev_closing_fallback.is_some();
            let mut since: Vec<(Ymd, i64)> = bal_mods_all
                .iter()
                .copied()
                .filter(|&(md, _)| {
                    (if include_anchor_mod {
                        md >= accrual_anchor
                    } else {
                        md > accrual_anchor
                    }) && md <= snapshot
                })
                .collect();
            let mut inside: i64 = since.iter().map(|m| m.1).sum();
            let stub_basis_prin = if rem_prin_raw > 0 {
                if let Some(b) = next_bill {
                    inside = crate::servicing::split_period_mods(&since, b.balance_mod_cents).0.iter().map(|m| m.1).sum();
                    b.opening_balance_cents
                } else if let Some(cb) = prev_closing_fallback {
                    inside = 0;
                    cb
                } else {
                    rem_prin_raw.saturating_add(future_prepaid_prin)
                }
            } else {
                0
            };
            let in_waived_month = waived_months.iter().any(|&(a, b)| accrual_anchor >= a && snapshot <= b);
            let (stub_unpaid, excess_future_prepaid) = if !in_waived_month
                && snapshot > accrual_anchor
                && stub_basis_prin > 0
            {
                // An advance or a reduction since the last due date counts from its own day.
                if let Some(b) = next_bill {
                    // So does principal paid ahead, when the bills were rebuilt after it.
                    let before = last_billed_idx
                        .and_then(|li| report.bills.get(li))
                        .map_or(input.principal_cents, |p| p.closing_balance_cents);
                    let ahead: Vec<(Ymd, i64)> = report
                        .deposit_traces
                        .iter()
                        .filter(|t| t.active && t.applied_as_of_snapshot)
                        .filter_map(|t| {
                            let d = Ymd::parse(&t.effective_date).filter(|&d| d > accrual_anchor)?;
                            let cents = if t.bill_allocations.is_empty() {
                                t.allocated_principal_cents
                            } else {
                                t.excess_to_principal_cents
                            };
                            (cents > 0).then_some((d, -cents))
                        })
                        .collect();
                    let mut absorbed = b.opening_balance_cents - before - inside;
                    if b.balance_mod_cents != 0
                        && inside == 0
                        && absorbed == b.balance_mod_cents
                        && since.iter().map(|m| m.1).sum::<i64>() == b.balance_mod_cents
                    {
                        // Initial-schedule bill already reflects `balance_mod_cents` in `opening_balance_cents`
                        // (e.g. `bal_mod` on `period_start`), while `since` already contains it (F3-666).
                        inside = b.balance_mod_cents;
                        absorbed = 0;
                    }
                    let mut absorbed_n = 0usize;
                    if let Some(n) =
                        (1..=ahead.len()).rev().find(|&n| ahead[..n].iter().map(|m| m.1).sum::<i64>() == absorbed)
                    {
                        since.extend_from_slice(&ahead[..n]);
                        since.sort_by_key(|&(d, _)| d);
                        inside += absorbed;
                        absorbed_n = n;
                    }
                    let next_bill_is_io = next_bill_idx >= onboarding_unpaid_count
                        && (next_bill_idx - onboarding_unpaid_count) < input.interest_only_periods as usize
                        && next_bill_idx + 1 < report.bills.len();
                    if next_bill_is_io {
                        // `refresh_io_bills` lowers IO interest for ALL principal paid (`amort_prin_timeline`),
                        // not only `excess_to_principal_cents` (#145 Small #8, F3-285).
                        let extra_io: Vec<(Ymd, i64)> = report
                            .deposit_traces
                            .iter()
                            .filter(|t| t.active && t.applied_as_of_snapshot)
                            .filter_map(|t| {
                                let d = Ymd::parse(&t.effective_date)
                                    .filter(|&d| d > accrual_anchor && d < snapshot)?;
                                let abs_c = if t.bill_allocations.is_empty() {
                                    t.allocated_principal_cents
                                } else {
                                    t.excess_to_principal_cents
                                };
                                let already_abs = absorbed_n > 0
                                    && ahead[..absorbed_n]
                                        .iter()
                                        .any(|&(ad, ac)| ad == d && -ac == abs_c);
                                let rem_p = if already_abs {
                                    (t.allocated_principal_cents - abs_c).max(0)
                                } else {
                                    t.allocated_principal_cents
                                };
                                (rem_p > 0).then_some((d, -rem_p))
                            })
                            .collect();
                        if !extra_io.is_empty() {
                            since.extend_from_slice(&extra_io);
                            since.sort_by_key(|&(d, _)| d);
                        }
                    }
                }
                let mut held = (stub_basis_prin - inside).max(0);
                let mut from = accrual_anchor;
                let mut stub_gross = 0i64;
                for (to, change) in since.into_iter().chain(std::iter::once((snapshot, 0))) {
                    if held > 0 && to > from {
                        match accrue_across_rates_and_anchors(
                            held,
                            from,
                            to,
                            effective_base_rate_m,
                            &rate_overrides_m,
                            input.convention,
                            input.rounding_mode,
                            effective_anchor_opt,
                            &anchor_schedule,
                            ppy,
                            None,
                            None,
                        ) {
                            Ok((part, _)) => stub_gross = stub_gross.saturating_add(part),
                            Err(e) => return (false, format!("Amortized stub accrual verification failed: {}", e)),
                        }
                    }
                    from = to;
                    held = held.saturating_add(change).max(0);
                }
                let offset = stub_gross.min(remaining_future_prepaid);
                (stub_gross - offset, remaining_future_prepaid - offset)
            } else {
                (0, remaining_future_prepaid)
            };

            let expected_prin = rem_prin_raw;
            let expected_unearned = excess_future_prepaid;
            let expected_prepaid_overpayment = (excess_future_prepaid - rem_prin_raw).max(0);
            let mut trace_overpayment = 0i64;
            for t in report.deposit_traces.iter().filter(|t| t.active && t.applied_as_of_snapshot) {
                match trace_overpayment.checked_add(t.unallocated_excess_cents) {
                    Some(v) => trace_overpayment = v,
                    None => return (false, "Overflow summing amortized trace unallocated excess.".into()),
                }
            }
            let expected_overpayment = trace_overpayment.checked_add(expected_prepaid_overpayment);
            if expected_prin != s.remaining_principal_cents || expected_unearned != s.unearned_interest_paid_cents {
                return (
                    false,
                    format!(
                        "Amortized remainingPrincipal/unearnedInterest mismatch: expected ({}, {}) != summary ({}, {}).",
                        expected_prin, expected_unearned, s.remaining_principal_cents, s.unearned_interest_paid_cents
                    ),
                );
            }

            let mut amort_int_adj = 0i64;
            for adj in &input.interest_adjustments {
                if !is_known(&adj.entered_date) {
                    continue;
                }
                if Ymd::parse(&adj.effective_date).is_some_and(|d| d <= snapshot) {
                    amort_int_adj = amort_int_adj.saturating_add(adj.amount_cents);
                }
            }
            let expected_accrued = unpaid_billed_interest
                .checked_add(stub_unpaid)
                .and_then(|v| v.checked_add(amort_int_adj))
                .map(|v| v.max(0));
            let expected_payoff = expected_accrued
                .and_then(|ai| expected_prin.checked_add(ai))
                .and_then(|v| v.checked_sub(expected_unearned))
                .map(|v| v.max(0))
                .and_then(|v| v.checked_add(s.unpaid_fees_cents))
                .map(|v| (v - s.origination_fee_rebate_cents).max(0));
            if expected_accrued != Some(s.accrued_interest_to_snapshot_cents)
                || expected_payoff != Some(s.payoff_quote_cents)
                || expected_overpayment != Some(s.unallocated_overpayment_cents)
                || report.highlights.overpayment_cents != s.unallocated_overpayment_cents
            {
                return (
                    false,
                    format!(
                        "Amortized payoff/overpayment mismatch: expected(unpaidInt={:?}, payoff={:?}, overpay={:?}) != summary(unpaidInt={}, payoff={}, overpay={}).",
                        expected_accrued,
                        expected_payoff,
                        expected_overpayment,
                        s.accrued_interest_to_snapshot_cents,
                        s.payoff_quote_cents,
                        s.unallocated_overpayment_cents
                    ),
                );
            }
            (
                true,
                format!(
                    "Independently reconciled Amortized payoff ({}¢ = {}¢ principal + {}¢ unpaid/stub interest + {}¢ unpaid fees) with 0¢ drift.",
                    s.payoff_quote_cents,
                    s.remaining_principal_cents,
                    s.accrued_interest_to_snapshot_cents,
                    s.unpaid_fees_cents
                ),
            )
        }
    }
}

/// Issue #170: Verify that across `MODIFY` and `FREQUENCY` transition boundaries (`eff` and `firstDueDate`),
/// payoff never falls day-over-day on clean days with no payment, credit, forgiveness, or fee waiver.
fn verify_modify_frequency_monotonicity(
    input: &ServicingLoanInput,
    report: &ServicingEvaluationReport,
) -> (bool, String) {
    let s = &report.summary;
    if s.origination_fee_rebate_cents != 0 || input.small_balance_cents != 0 {
        return (true, String::new());
    }
    let Some(start) = Ymd::parse(&input.start_date) else {
        return (true, String::new());
    };
    let Some(snapshot) = Ymd::parse(&input.snapshot_date) else {
        return (true, String::new());
    };
    let op_as_of = input.opening.as_ref().and_then(|o| Ymd::parse(&o.as_of));
    let as_known_on = input.as_known_on_date.as_deref().and_then(Ymd::parse);
    let is_known = |ed: &Option<String>| -> bool {
        match (as_known_on, ed.as_deref().and_then(Ymd::parse)) {
            (Some(ak), Some(e)) => e <= ak,
            _ => true,
        }
    };
    let mut check_dates: Vec<Ymd> = Vec::new();
    for ch in &input.changes {
        match ch {
            ServicingChange::Modify {
                effective_date,
                entered_date,
                first_due_date,
                unpaid_interest,
                ..
            } if is_known(entered_date) => {
                if let Some(eff) = Ymd::parse(effective_date) {
                    if eff <= snapshot {
                        if *unpaid_interest != crate::servicing::ModifyUnpaidInterestRule::Forgive {
                            check_dates.push(eff);
                        }
                        if let Some(fd) = Ymd::parse(first_due_date) {
                            if fd <= snapshot {
                                check_dates.push(fd);
                            }
                        }
                    }
                }
            }
            ServicingChange::Frequency {
                effective_date,
                entered_date,
                first_due_date,
                ..
            } if is_known(entered_date) => {
                if let Some(eff) = Ymd::parse(effective_date) {
                    if eff <= snapshot {
                        check_dates.push(eff);
                        if let Some(fd) = Ymd::parse(first_due_date) {
                            if fd <= snapshot {
                                check_dates.push(fd);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if check_dates.is_empty() {
        return (true, String::new());
    }
    check_dates.sort();
    check_dates.dedup();
    for d in check_dates {
        if d <= start || d > snapshot || op_as_of.is_some_and(|o| d <= o) {
            continue;
        }
        // Only assert monotonicity on clean days without any payoff-reducing event on `d`.
        let has_dep_or_rf = input.deposits.iter().any(|dep| {
            dep.active
                && is_known(&dep.entered_date)
                && (Ymd::parse(&dep.effective_date) == Some(d)
                    || dep.refunds.iter().any(|r| {
                        is_known(&r.entered_date) && Ymd::parse(&r.effective_date) == Some(d)
                    }))
        });
        let has_neg_bm = input.balance_modifications.iter().any(|bm| {
            is_known(&bm.entered_date)
                && bm.amount_cents < 0
                && Ymd::parse(&bm.effective_date) == Some(d)
        });
        let has_neg_ia = input.interest_adjustments.iter().any(|a| {
            is_known(&a.entered_date)
                && a.amount_cents < 0
                && Ymd::parse(&a.effective_date) == Some(d)
        });
        let has_fee_waiver = input.fees.iter().any(|f| {
            is_known(&f.waive_entered_date)
                && f.waived_date.as_deref().and_then(Ymd::parse) == Some(d)
        });
        let has_forgive_cancel_or_waived_skip = input.changes.iter().any(|c| match c {
            ServicingChange::Forgive { effective_date, entered_date, .. }
            | ServicingChange::Cancel { effective_date, entered_date, .. } => {
                is_known(entered_date) && Ymd::parse(effective_date) == Some(d)
            }
            ServicingChange::Modify { effective_date, entered_date, unpaid_interest, .. } => {
                is_known(entered_date)
                    && *unpaid_interest == ModifyUnpaidInterestRule::Forgive
                    && Ymd::parse(effective_date) == Some(d)
            }
            ServicingChange::Skip { due_date, effective_date, entered_date, interest, .. } => {
                is_known(entered_date)
                    && *interest == SkipInterestRule::Waived
                    && (Ymd::parse(due_date) == Some(d) || Ymd::parse(effective_date) == Some(d))
            }
            _ => false,
        });
        if has_dep_or_rf
            || has_neg_bm
            || has_neg_ia
            || has_fee_waiver
            || has_forgive_cancel_or_waived_skip
        {
            continue;
        }
        let mut prev_in = input.clone();
        prev_in.amounts_asked.clear();
        prev_in.snapshot_date = d.add_days(-1).to_iso();
        let Ok(prev_rep) = evaluate_servicing_loan(&prev_in) else {
            continue;
        };
        // Money that waits for its due date (`ON_DUE_DATE`) is still in the payoff and comes off it when it is applied:
        // compare what is owed after that money on both days (#189).
        let owed = |t: &crate::servicing::ServicingSummary| t.payoff_quote_cents.saturating_sub(t.held_early_payments_cents);
        let (curr_payoff, curr_paid_fees) = if d == snapshot {
            (owed(s), s.total_paid_fees_cents)
        } else {
            let mut cur_in = input.clone();
            cur_in.amounts_asked.clear();
            cur_in.snapshot_date = d.to_iso();
            match evaluate_servicing_loan(&cur_in) {
                Ok(r) => (owed(&r.summary), r.summary.total_paid_fees_cents),
                Err(_) => continue,
            }
        };
        let prev_payoff = owed(&prev_rep.summary);
        let released_fees = prev_rep
            .summary
            .total_paid_fees_cents
            .saturating_sub(curr_paid_fees)
            .max(0);
        if curr_payoff.saturating_add(released_fees) < prev_payoff {
            return (
                false,
                format!(
                    "MODIFY/FREQUENCY payoff fell overnight without payment/credit/forgiveness: {}¢ on {} -> {}¢ on {}.",
                    prev_payoff,
                    d.add_days(-1),
                    curr_payoff,
                    d
                ),
            );
        }
    }
    (true, String::new())
}

/// Pure schedule-level conservation certification (used by tests and Kani harnesses).
/// Fails closed (`false`) on invalid, negative, zero-term, or overflowing inputs.
pub fn verify_fixed_schedule_conservation(
    start: Ymd,
    principal_cents: i64,
    annual_rate_bps: i64,
    term_months: u32,
) -> bool {
    let Ok(sched) = try_build_fixed_monthly_schedule(start, principal_cents, annual_rate_bps, term_months) else {
        return false;
    };
    if sched.schedule.len() != term_months as usize
        || sched.regular_payment_cents < 0
        || sched.total_interest_cents < 0
        || sched.total_payment_cents < principal_cents
    {
        return false;
    }
    let mut sum_prin = 0i64;
    for row in &sched.schedule {
        if row.opening_cents < 0
            || row.closing_cents < 0
            || row.principal_cents < 0
            || row.interest_cents < 0
            || row.payment_cents < 0
        {
            return false;
        }
        if row.opening_cents.checked_sub(row.principal_cents) != Some(row.closing_cents) {
            return false;
        }
        if row.principal_cents.checked_add(row.interest_cents) != Some(row.payment_cents) {
            return false;
        }
        match sum_prin.checked_add(row.principal_cents) {
            Some(next) => sum_prin = next,
            None => return false,
        }
    }
    sum_prin == principal_cents && sched.schedule.last().map(|r| r.closing_cents) == Some(0)
}

// ==================== TIER 1: NATIVE RUST KANI FORMAL PROOF HARNESSES ====================
/// Independent forward-cash-refund sanity verifier for DSI & MONTHLY_ON_BALANCE (#147).
/// Verifies that forward-dated cash refunds (`mode == CASH_REFUND` / `isAdhocRefund == true`)
/// never back-date interest before their effective date and that principal conservation holds.
fn verify_forward_cash_refund_conservation(
    input: &ServicingLoanInput,
    report: &ServicingEvaluationReport,
) -> (bool, String) {
    let s = &report.summary;
    let Some(start) = Ymd::parse(&input.start_date) else {
        return (false, "Invalid startDate during forward refund check.".into());
    };
    let Some(snapshot) = Ymd::parse(&input.snapshot_date) else {
        return (false, "Invalid snapshotDate during forward refund check.".into());
    };
    if s.total_refunded_cents <= 0 {
        return (
            false,
            "Forward cash refund present in input but summary.totalRefundedCents == 0.".into(),
        );
    }
    let bal_mod_sum: i64 = input
        .balance_modifications
        .iter()
        .filter(|bm| Ymd::parse(&bm.effective_date).is_some_and(|d| d >= start && d <= snapshot))
        .map(|bm| bm.amount_cents)
        .fold(0i64, i64::saturating_add);
    let base_prin = input.opening.as_ref().map_or(input.principal_cents, |o| o.principal_cents);
    let expected_prin = base_prin
        .saturating_add(bal_mod_sum)
        .saturating_sub(s.total_paid_principal_cents);
    let as_known_ymd = input
        .as_known_on_date
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .and_then(Ymd::parse);
    let neg_int_adj_cap: i64 = if input.interest_adjustment_credit_to_principal {
        input
            .interest_adjustments
            .iter()
            .filter(|a| {
                a.amount_cents < 0
                    && Ymd::parse(&a.effective_date).is_some_and(|d| d <= snapshot)
                    && as_known_ymd.is_none_or(|ak| {
                        a.entered_date
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                            .and_then(Ymd::parse)
                            .is_none_or(|ed| ed <= ak)
                    })
            })
            .map(|a| a.amount_cents.saturating_neg())
            .fold(0i64, i64::saturating_add)
    } else {
        0
    };
    let prin_credit_cap = neg_int_adj_cap
        .saturating_add(s.origination_fee_rebate_cents.max(0))
        .saturating_add(s.unused_interest_credit_cents.max(0));
    let exp_nonneg = expected_prin.max(0);
    let prin_diff = exp_nonneg.saturating_sub(s.remaining_principal_cents);
    if s.remaining_principal_cents > exp_nonneg || prin_diff > prin_credit_cap {
        return (
            false,
            format!(
                "Forward cash refund principal conservation failed: expected {}¢ (credit cap {}¢) != summary.remainingPrincipalCents {}¢.",
                exp_nonneg,
                prin_credit_cap,
                s.remaining_principal_cents
            ),
        );
    }
    // Check that no applied cash deposit has `refunded_cents` silently exceeding `gross_amount_cents`
    // and that standalone `isAdhocRefund` deposits are recorded in `depositTraces`.
    for d in &input.deposits {
        if d.active && d.is_adhoc_refund {
            if let Some(deff) = Ymd::parse(&d.effective_date) {
                if deff <= snapshot {
                    let recorded = report
                        .deposit_traces
                        .iter()
                        .any(|t| t.deposit_id == d.id && t.applied_as_of_snapshot && t.refunded_cents == d.amount_cents);
                    if !recorded {
                        return (
                            false,
                            format!(
                                "Ad-hoc refund deposit '{}' ({}¢ on {}) was not applied in depositTraces.",
                                d.id, d.amount_cents, d.effective_date
                            ),
                        );
                    }
                }
            }
        }
    }
    // #153 Part A: Held overpayment must be consumed before reopening a loan whenever deposits can reach principal.
    if !report.highlights.is_paid_in_full && s.remaining_principal_cents > 0 {
        let all_reach_principal = input
            .deposits
            .iter()
            .all(|d| d.apply_to.is_empty() || d.apply_to.iter().any(|b| b == "PRINCIPAL"))
            && (input.allocation_strategy != crate::servicing::AllocationStrategy::CustomOrder
                || input.custom_waterfall.iter().any(|b| b == "PRINCIPAL"));
        let sum_trace_excess: i64 = report
            .deposit_traces
            .iter()
            .filter(|t| t.active && t.applied_as_of_snapshot)
            .map(|t| t.unallocated_excess_cents)
            .fold(0i64, i64::saturating_add);
        if all_reach_principal && sum_trace_excess > 0 {
            return (
                false,
                format!(
                    "Forward cash refund left {}¢ held in unallocated overpayment while loan remains open with {}¢ principal owed.",
                    sum_trace_excess, s.remaining_principal_cents
                ),
            );
        }
    }
    // #163 Check 2: On clean AMORTIZED loans with no rate/term/balance changes, refunds of early
    // payments or extra principal cannot add phantom interest: payoff == zero-payment payoff - cash kept.
    let no_trace_paid_off = report
        .deposit_traces
        .iter()
        .filter(|t| t.active && t.applied_as_of_snapshot)
        .all(|t| t.loan_principal_after_cents > 0);
    let no_near_payoff = !report.accrual_lines.iter().any(|l| {
        matches!(
            l.note.as_deref(),
            Some("Amortized post-near-payoff accrual" | "Amortized near-payoff settlement")
        )
    });
    let last_due_ok = report
        .bills
        .last()
        .and_then(|b| Ymd::parse(&b.due_date))
        .is_some_and(|ld| ld >= snapshot);
    if input.billing_model == BillingModel::Amortized
        && !report.highlights.is_paid_in_full
        && input.opening.is_none()
        && input.changes.is_empty()
        && input.rate_overrides.is_empty()
        && input.balance_modifications.is_empty()
        && input.interest_adjustments.is_empty()
        && input.fees.is_empty()
        && input.per_term_fees.is_empty()
        && input.late_fee_rule.is_none()
        && input.interest_only_periods == 0
        && !input.credit_unused_days_on_payoff
        && input.small_balance_cents == 0
        && input.origination_fee_cents == 0
        && s.written_off_small_balance_cents == 0
        && s.unallocated_overpayment_cents == 0
        && no_near_payoff
        && no_trace_paid_off
        && last_due_ok
    {
        if !input.deposits.is_empty() {
            let mut zero_in = input.clone();
            zero_in.deposits.clear();
            if let Ok(zero_rep) = crate::servicing::evaluate_servicing_loan(&zero_in) {
                let payoff_zero = zero_rep.summary.payoff_quote_cents;
                let expected = payoff_zero.saturating_sub(s.total_paid_cents);
                if s.payoff_quote_cents != expected {
                    return (
                        false,
                        format!(
                            "AMORTIZED refund payoff conservation failed: actual {}¢ != zero-payment payoff {}¢ - cash kept {}¢ = {}¢.",
                            s.payoff_quote_cents, payoff_zero, s.total_paid_cents, expected
                        ),
                    );
                }
            }
        } else if input.skipped_periods.is_empty() {
            if let Ok(rate_m) = resolve_rate_millionths(input.annual_rate_bps, input.annual_rate_pct) {
                let billed_int: i64 = report
                    .bills
                    .iter()
                    .filter(|b| Ymd::parse(&b.due_date).is_some_and(|d| d <= snapshot))
                    .map(|b| b.scheduled_interest_cents)
                    .fold(0i64, i64::saturating_add);
                let last_billed_due = report
                    .bills
                    .iter()
                    .filter_map(|b| Ymd::parse(&b.due_date))
                    .filter(|&d| d <= snapshot)
                    .max();
                let accrual_anchor = last_billed_due.unwrap_or(start);
                let next_bill_prin = report
                    .bills
                    .iter()
                    .find(|b| Ymd::parse(&b.due_date).is_some_and(|d| d > snapshot))
                    .map(|b| b.opening_balance_cents)
                    .unwrap_or(0);
                let use_anc = matches!(
                    input.payment_frequency,
                    crate::servicing::PaymentFrequency::Monthly
                        | crate::servicing::PaymentFrequency::SemiMonthly
                );
                let dd = input.payment_frequency.month_end_due_day(
                    input.convention,
                    input.due_day.unwrap_or(start.day),
                    first_due_days(input),
                );
                let first_due = report.bills.first().and_then(|b| Ymd::parse(&b.due_date));
                let p1_anc = if input.convention == DayCountConvention::Thirty360Us {
                    Some(encode_us30_anchor(
                        if use_anc { dd } else { 0 },
                        if use_anc { us30_period_clamps_31st(start, first_due, dd) } else { start.day >= 30 },
                    ))
                } else if use_anc {
                    Some(dd)
                } else {
                    None
                };
                let mut sched = Vec::new();
                if let Some(c0) = p1_anc {
                    sched.push((start, c0));
                    if input.convention == DayCountConvention::Thirty360Us && use_anc {
                        let c1 = encode_us30_anchor(dd, dd >= 30);
                        if c1 != c0 {
                            if let Some(d1) = first_due {
                                sched.push((d1, c1));
                            }
                        }
                    }
                }
                let stub_res = if snapshot > accrual_anchor && next_bill_prin > 0 {
                    accrue_across_rates_and_anchors(
                        next_bill_prin,
                        accrual_anchor,
                        snapshot,
                        rate_m,
                        &[],
                        input.convention,
                        input.rounding_mode,
                        p1_anc,
                        &sched,
                        input.payment_frequency.periods_per_year_u32(),
                        None,
                        None,
                    )
                    .map(|(v, _)| v)
                } else {
                    Ok(0)
                };
                if let Ok(stub) = stub_res {
                    let payoff_zero = input
                        .principal_cents
                        .saturating_add(billed_int)
                        .saturating_add(stub);
                    let expected = payoff_zero.saturating_sub(s.total_paid_cents);
                    if s.payoff_quote_cents != expected {
                        return (
                            false,
                            format!(
                                "AMORTIZED refund payoff conservation failed: actual {}¢ != zero-payment payoff {}¢ - cash kept {}¢ = {}¢.",
                                s.payoff_quote_cents, payoff_zero, s.total_paid_cents, expected
                            ),
                        );
                    }
                }
            }
        }
    }
    // #190: On the day a forward cash refund executes in DSI or MOB, payoff must rise by that exact amount.
    if input.billing_model != BillingModel::Amortized
        && input.early_installments != crate::servicing::EarlyInstallmentRule::OnDueDate
        && s.held_early_payments_cents == 0
        && input.fees.is_empty()
        && input.per_term_fees.is_empty()
        && input.late_fee_rule.is_none()
        && input.origination_fee_cents == 0
        && input.small_balance_cents == 0
        && !input.credit_unused_days_on_payoff
        && input.interest_only_periods == 0
        && s.unallocated_overpayment_cents == 0
        && s.unused_interest_credit_cents == 0
        && !input.changes.iter().any(|c| {
            matches!(c, ServicingChange::Cancel { .. })
                || matches!(c, ServicingChange::Forgive { forgive_remaining: true, .. })
        })
    {
        let mob_ok = input.billing_model != BillingModel::MonthlyOnBalance
            || (!input.changes.iter().any(|c| {
                matches!(
                    c,
                    ServicingChange::Modify { .. }
                        | ServicingChange::Frequency { .. }
                        | ServicingChange::DueDate { .. }
                )
            }) || (input.convention == DayCountConvention::Thirty360
                && !input.changes.iter().any(|c| matches!(c, ServicingChange::DueDate { .. }))));
        if mob_ok {
            let mut rf_sum = 0i64;
            let mut without_rf = input.clone();
            let is_known_rf = |ed: &Option<String>| -> bool {
                match (as_known_ymd, ed.as_deref().and_then(Ymd::parse)) {
                    (Some(ak), Some(e)) => e <= ak,
                    _ => true,
                }
            };
            for dep in &mut without_rf.deposits {
                if !dep.active || !is_known_rf(&dep.entered_date) {
                    continue;
                }
                if dep.is_adhoc_refund && Ymd::parse(&dep.effective_date) == Some(snapshot) {
                    rf_sum = rf_sum.saturating_add(dep.amount_cents.max(0));
                    dep.active = false;
                    continue;
                }
                let mut kept_refunds = Vec::with_capacity(dep.refunds.len());
                for r in dep.refunds.drain(..) {
                    if is_known_rf(&r.entered_date)
                        && r.mode != crate::servicing::RefundMode::BackdatedReversal
                        && Ymd::parse(&r.effective_date) == Some(snapshot)
                        && Ymd::parse(&dep.effective_date).is_some_and(|de| de < snapshot)
                    {
                        rf_sum = rf_sum.saturating_add(r.amount_cents.max(0));
                    } else {
                        kept_refunds.push(r);
                    }
                }
                dep.refunds = kept_refunds;
            }
            if rf_sum > 0 {
                without_rf.amounts_asked.clear();
                if let Ok(without_rep) = crate::servicing::evaluate_servicing_loan(&without_rf) {
                    if !without_rep.highlights.is_paid_in_full
                        && without_rep.summary.unallocated_overpayment_cents == 0
                        && without_rep.summary.unused_interest_credit_cents == 0
                        && !(input.billing_model == BillingModel::MonthlyOnBalance
                            && without_rep
                                .accrual_lines
                                .iter()
                                .any(|l| Ymd::parse(&l.to_date).is_some_and(|td| td > snapshot)))
                    {
                        let jump = s.payoff_quote_cents.saturating_sub(without_rep.summary.payoff_quote_cents);
                        if (jump - rf_sum).abs() > 2 {
                            return (
                                false,
                                format!(
                                    "Forward cash refund day payoff jump mismatch: without refund {}¢, with {}¢ refund {}¢ (jump {}¢ != {}¢) (#190).",
                                    without_rep.summary.payoff_quote_cents,
                                    rf_sum,
                                    s.payoff_quote_cents,
                                    jump,
                                    rf_sum
                                ),
                            );
                        }
                    }
                }
            }
        }
    }
    // #164 Part A: On clean AMORTIZED interest-only loans, future IO bills after a refund must
    // match the loan's current remaining principal balance (never remain stale at a lower balance).
    if input.billing_model == BillingModel::Amortized
        && input.interest_only_periods > 0
        && !report.highlights.is_paid_in_full
        && input.opening.is_none()
        && input.changes.is_empty()
        && input.rate_overrides.is_empty()
        && input.balance_modifications.is_empty()
        && input.interest_adjustments.is_empty()
        && no_trace_paid_off
    {
        if let Ok(rate_m) = resolve_rate_millionths(input.annual_rate_bps, input.annual_rate_pct) {
            let use_anc = matches!(
                input.payment_frequency,
                crate::servicing::PaymentFrequency::Monthly
                    | crate::servicing::PaymentFrequency::SemiMonthly
            );
            let dd = input
                .due_day
                .or_else(|| input.first_due_date.as_deref().and_then(Ymd::parse).map(|d| d.day))
                .unwrap_or(start.day);
            let dd = input.payment_frequency.month_end_due_day(input.convention, dd, first_due_days(input));
            let first_due = report.bills.first().and_then(|b| Ymd::parse(&b.due_date));
            let c0 = if input.convention == DayCountConvention::Thirty360Us {
                Some(encode_us30_anchor(
                    if use_anc { dd } else { 0 },
                    if use_anc { us30_period_clamps_31st(start, first_due, dd) } else { dd >= 30 },
                ))
            } else if use_anc {
                Some(dd)
            } else {
                None
            };
            let mut sched = Vec::new();
            if let Some(code0) = c0 {
                sched.push((start, code0));
                if input.convention == DayCountConvention::Thirty360Us && use_anc {
                    let code1 = encode_us30_anchor(dd, dd >= 30);
                    if code1 != code0 {
                        if let Some(d1) = report.bills.first().and_then(|b| Ymd::parse(&b.due_date)) {
                            sched.push((d1, code1));
                        }
                    }
                }
            }
            for (bi, b) in report.bills.iter().enumerate() {
                if bi >= input.interest_only_periods as usize || b.total_due_cents == 0 {
                    continue;
                }
                if let (Some(ps), Some(due)) = (Ymd::parse(&b.period_start), Ymd::parse(&b.due_date)) {
                    if due > snapshot && ps >= snapshot && due > ps {
                        if let Ok((exp_i, _)) = accrue_across_rates_and_anchors(
                            s.remaining_principal_cents,
                            ps,
                            due,
                            rate_m,
                            &[],
                            input.convention,
                            input.rounding_mode,
                            c0,
                            &sched,
                            input.payment_frequency.periods_per_year_u32(),
                            None,
                            None,
                        ) {
                            if b.closing_balance_cents != s.remaining_principal_cents
                                || b.scheduled_interest_cents != exp_i
                            {
                                return (
                                    false,
                                    format!(
                                        "Stale AMORTIZED IO bill #{} after refund: bill(bal={}¢, int={}¢) != expected(bal={}¢, int={}¢).",
                                        b.bill_no,
                                        b.closing_balance_cents,
                                        b.scheduled_interest_cents,
                                        s.remaining_principal_cents,
                                        exp_i
                                    ),
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    (
        true,
        format!(
            "Independently verified forward cash refund principal conservation ({}¢ refunded, {}¢ remaining principal).",
            s.total_refunded_cents, s.remaining_principal_cents
        ),
    )
}

/// Independent non-circular Regulation Z Appendix J PV equation check (#209).
/// Recomputes unit-periods directly from Appendix J (b)(3)–(b)(5) without calling `tila.rs`,
/// catching single-payment compounding bugs and ±0.02%+ APR tampering.
fn verify_tila_appendix_j(
    input: &ServicingLoanInput,
    report: &ServicingEvaluationReport,
) -> bool {
    let t = &report.tila;
    if t.payment_schedule.is_empty() || t.amount_financed_cents <= 0 {
        return true;
    }
    let Some(start) = Ymd::parse(&input.start_date) else {
        return false;
    };
    let as_known = input.as_known_on_date.as_deref().and_then(Ymd::parse);
    let initial_af = input.principal_cents.saturating_sub(input.origination_fee_cents);
    if initial_af <= 0 {
        return true;
    }
    let mut advances: Vec<(Ymd, i64)> = vec![(start, initial_af)];
    for bm in &input.balance_modifications {
        if !bm.planned_at_origination || bm.amount_cents <= 0 {
            continue;
        }
        if let (Some(cutoff), Some(ed_s)) = (as_known, bm.entered_date.as_deref()) {
            if Ymd::parse(ed_s).is_some_and(|ed| ed > cutoff) {
                continue;
            }
        }
        if let Some(d) = Ymd::parse(&bm.effective_date) {
            if d >= start {
                advances.push((d, bm.amount_cents));
            }
        }
    }
    let mut all_dates: Vec<Ymd> = Vec::with_capacity(t.payment_schedule.len());
    let mut payments: Vec<(Ymd, i64)> = Vec::new();
    for r in &t.payment_schedule {
        let Some(d) = Ymd::parse(&r.payment_date) else {
            return false;
        };
        all_dates.push(d);
        if r.payment_amount_cents > 0 {
            payments.push((d, r.payment_amount_cents));
        }
    }
    if payments.is_empty() {
        return t.annual_percentage_rate_pct == 0.0;
    }
    let total_adv: i128 = advances.iter().map(|&(_, a)| a as i128).sum();
    let total_pmt: i128 = payments.iter().map(|&(_, p)| p as i128).sum();
    if total_pmt <= total_adv {
        return t.annual_percentage_rate_pct == 0.0;
    }
    let step_back = |due: Ymd, months: i32, day: u8| -> Ymd {
        let total = due.year * 12 + due.month as i32 - 1 - months;
        let (y, m) = (total.div_euclid(12), (total.rem_euclid(12) + 1) as u8);
        Ymd::new(y, m, day.min(crate::date::days_in_month(y, m))).unwrap()
    };
    type DatedFlow = (u32, f64, i64);
    let (adv_tf, pmt_tf, ppy): (Vec<DatedFlow>, Vec<DatedFlow>, f64) =
        if advances.len() == 1 && payments.len() == 1 && payments[0].0 > start {
            // Appendix J (b)(4)(ii) and (b)(5)(v)-(vii) written independently
            let due = payments[0].0;
            let mut m = (due.year - start.year) * 12 + due.month as i32 - start.month as i32;
            let whole = m > 0
                && (step_back(due, m, due.day) == start
                    || start.add_months(m, Some(start.day)) == due);
            if !whole && step_back(due, m, due.day) < start {
                m -= 1;
            }
            let (tu, fu, per_y) = if m < 12 {
                let py = if whole {
                    12.0 / m as f64
                } else {
                    365.0 / start.days_between(due) as f64
                };
                (1u32, 0.0f64, py)
            } else {
                let yrs = m / 12;
                if whole {
                    (yrs as u32, (m % 12) as f64 / 12.0, 1.0)
                } else {
                    let rest = start.days_between(step_back(due, yrs * 12, due.day)).max(0);
                    (yrs as u32 + (rest / 365) as u32, (rest % 365) as f64 / 365.0, 1.0)
                }
            };
            (vec![(0, 0.0, advances[0].1)], vec![(tu, fu, payments[0].1)], per_y)
        } else {
            let per_y = input.payment_frequency.periods_per_year();
            let is_last = |d: &Ymd| d.day == crate::date::days_in_month(d.year, d.month);
            let units_from_start = |d: Ymd, series_ref: &[Ymd]| -> (u32, f64) {
                if d <= start {
                    return (0, 0.0);
                }
                let days = start.days_between(d).max(0);
                let mpu = 12.0 / per_y;
                let whole_m = (mpu - mpu.round()).abs() < 1e-9 && (1.0..=12.0).contains(&mpu.round());
                if whole_m || (per_y - 24.0).abs() < 1e-9 {
                    let day = if series_ref.len() > 1 && series_ref.iter().all(is_last) {
                        31
                    } else {
                        let usual = series_ref.iter().map(|x| x.day).max().unwrap_or(d.day);
                        if d.month == 2 && is_last(&d) && (usual == 29 || usual == 30) {
                            usual
                        } else {
                            d.day
                        }
                    };
                    let mut m = ((d.year - start.year) * 12 + d.month as i32 - start.month as i32).max(0);
                    while m > 0 && step_back(d, m, day) < start {
                        m -= 1;
                    }
                    let left = if m == 0 {
                        days
                    } else {
                        start.days_between(step_back(d, m, day)).max(0)
                    };
                    if mpu < 11.5 {
                        let unit = (30.0 * mpu).round() as i64;
                        let n = 30 * m as i64 + left;
                        ((n / unit) as u32, (n % unit) as f64 / unit as f64)
                    } else {
                        let years = m / 12;
                        if left == 0 {
                            (years as u32, (m % 12) as f64 / 12.0)
                        } else {
                            let rest = if years == 0 {
                                days
                            } else {
                                start.days_between(step_back(d, years * 12, day)).max(0)
                            };
                            (years as u32 + (rest / 365) as u32, (rest % 365) as f64 / 365.0)
                        }
                    }
                } else {
                    match per_y.round() as i64 {
                        13 => ((days / 28) as u32, (days % 28) as f64 / 28.0),
                        26 => ((days / 14) as u32, (days % 14) as f64 / 14.0),
                        52 => ((days / 7) as u32, (days % 7) as f64 / 7.0),
                        _ => {
                            let u = days as f64 * per_y / 365.0;
                            (u.floor() as u32, u.fract().clamp(0.0, 1.0 - 1e-12))
                        }
                    }
                }
            };
            // Appendix J (c)(1) independent check for regular twice-a-month schedules (#213):
            // equal unit-period spacing (t0 + k, f0) from the first payment's even-parity measuring day.
            let months_apart = |a: Ymd, b: Ymd| 12 * (b.year - a.year) + b.month as i32 - a.month as i32;
            let parity_range = |sub: &[Ymd]| -> Option<(i32, i32)> {
                if !sub.windows(2).all(|w| months_apart(w[0], w[1]) == 1) {
                    return None;
                }
                let max_d = sub.iter().map(|x| x.day).max()?;
                if !sub.iter().all(|x| x.day == max_d.min(crate::date::days_in_month(x.year, x.month))) {
                    return None;
                }
                if sub.len() == 1 && sub[0].month == 2 && is_last(&sub[0]) {
                    Some((sub[0].day as i32, 30))
                } else {
                    let tgt = max_d.min(30) as i32;
                    Some((tgt, tgt))
                }
            };
            let even_dates: Vec<Ymd> = all_dates.iter().copied().step_by(2).collect();
            let odd_dates: Vec<Ymd> = all_dates.iter().copied().skip(1).step_by(2).collect();
            let is_reg_semi = (per_y - 24.0).abs() < 1e-9
                && all_dates.len() >= 2
                && all_dates[0] >= start
                && all_dates.windows(2).all(|w| w[0] < w[1])
                && match (parity_range(&even_dates), parity_range(&odd_dates)) {
                    (Some((e_lo, e_hi)), Some((o_lo, o_hi))) => (e_lo..=e_hi).any(|te| {
                        (o_lo..=o_hi).any(|to| {
                            all_dates.windows(2).enumerate().all(|(i, w)| {
                                let (ta, tb) = if i % 2 == 0 { (te, to) } else { (to, te) };
                                (13..=17).contains(&(30 * months_apart(w[0], w[1]) + tb - ta))
                            })
                        })
                    }),
                    _ => false,
                };
            let semi_t0 = if is_reg_semi {
                Some(units_from_start(all_dates[0], &even_dates))
            } else {
                None
            };
            let units_for = |d: Ymd| -> (u32, f64) {
                if d <= start {
                    return (0, 0.0);
                }
                if let Some((t0, f0)) = semi_t0 {
                    if let Some(k) = all_dates.iter().position(|&x| x == d) {
                        return (t0 + k as u32, f0);
                    }
                }
                units_from_start(d, &all_dates)
            };
            let a_tf = advances
                .iter()
                .map(|&(d, a)| {
                    let (w, f) = units_for(d);
                    (w, f, a)
                })
                .collect();
            let p_tf = payments
                .iter()
                .map(|&(d, p)| {
                    let (tu, fu) = units_for(d);
                    (tu, fu, p)
                })
                .collect();
            (a_tf, p_tf, per_y)
        };
    let pv = |series: &[(u32, f64, i64)], r: f64| -> f64 {
        let mut s = 0.0;
        let base = 1.0 + r;
        for &(tu, fu, amt) in series {
            let denom = (1.0 + fu * r) * base.powi(tu as i32);
            if denom.is_finite() && denom > 0.0 {
                s += amt as f64 / denom;
            }
        }
        s
    };
    let net_diff = |r: f64| pv(&pmt_tf, r) - pv(&adv_tf, r);
    let apr = t.annual_percentage_rate_pct;
    if !apr.is_finite() || apr < 0.0 {
        return false;
    }
    let tol = (total_adv as f64) * 1e-12 + 1e-2;
    let r_lo = ((apr - 0.01).max(0.0)) / (100.0 * ppy);
    let r_hi = (apr + 0.01) / (100.0 * ppy);
    net_diff(r_lo) >= -tol && net_diff(r_hi) <= tol
}

/// Independent day-by-day accrual sanity check (#145 Nice-to-have #5).
/// Walks 1 day at a time from `start` to `snapshot` using pure `year_fraction(d, d+1, conv)`
/// rational arithmetic without reusing servicing accrual helpers, catching silent interest
/// wipeouts (like #141) or missed accrual (like #140 / #143).
fn verify_daily_accrual_sanity(
    input: &ServicingLoanInput,
    report: &ServicingEvaluationReport,
) -> (bool, String) {
    let s = &report.summary;
    if input.opening.is_some()
        || input.interest_only_periods > 0
        || input.credit_unused_days_on_payoff
        || input.small_balance_cents > 0
        || s.origination_fee_rebate_cents > 0
        || s.total_forgiven_cents > 0
        || s.written_off_small_balance_cents > 0
        || !input.interest_adjustments.is_empty()
        || !input.rate_overrides.is_empty()
        || input.rate_floor_bps.is_some()
        || input.rate_cap_bps.is_some()
        || input.accrual_suspended_from_opening_check()
        || input.deposits.iter().any(|d| d.returned_date.is_some() || !d.refunds.is_empty() || d.is_adhoc_refund)
        || input.changes.iter().any(|c| {
            matches!(
                c,
                ServicingChange::Cancel { .. }
                    | ServicingChange::Forgive { .. }
                    | ServicingChange::Modify { .. }
                    | ServicingChange::AddToPrincipal { .. }
                    | ServicingChange::SetAside { .. }
                    | ServicingChange::Skip { .. }
                    | ServicingChange::Rate { .. }
                    | ServicingChange::Frequency { .. }
                    | ServicingChange::AccrualSuspend { .. }
                    | ServicingChange::AccrualResume { .. }
                    | ServicingChange::ReAge { .. }
            )
        })
        || !matches!(
            input.convention,
            DayCountConvention::Actual360
                | DayCountConvention::Actual365
                | DayCountConvention::ActualActual
                | DayCountConvention::ActualActualIcma
                | DayCountConvention::Thirty360
                | DayCountConvention::Thirty360Us
        )
    {
        return (true, String::new());
    }
    let (Some(start), Some(snapshot)) =
        (Ymd::parse(&input.start_date), Ymd::parse(&input.snapshot_date))
    else {
        return (true, String::new());
    };
    let span = start.days_between(snapshot);
    if !(0..=1500).contains(&span) {
        return (true, String::new());
    }
    let Ok(rate_m) = resolve_rate_millionths(input.annual_rate_bps, input.annual_rate_pct) else {
        return (true, String::new());
    };
    if rate_m <= 0 {
        return (true, String::new());
    }
    // Build net principal change map by date (balance modifications + principal payments).
    let mut delta_by_day: std::collections::BTreeMap<Ymd, i64> = std::collections::BTreeMap::new();
    for bm in &input.balance_modifications {
        if let Some(d) = Ymd::parse(&bm.effective_date) {
            if d >= start && d <= snapshot {
                *delta_by_day.entry(d).or_insert(0) += bm.amount_cents;
            }
        }
    }
    let mut applied_deposits = 0i64;
    for t in report.deposit_traces.iter().filter(|t| t.active && t.applied_as_of_snapshot) {
        if t.held_until_due_date.is_some() {
            continue;
        }
        if let Some(d) = Ymd::parse(&t.effective_date) {
            if d >= start && d <= snapshot {
                *delta_by_day.entry(d).or_insert(0) -= t.allocated_principal_cents;
                applied_deposits += 1;
            }
        }
    }
    let mut bal = input.principal_cents;
    let mut cur = start;
    // Exact daily rational accumulator in units of `1 / (1_000_000 * 360 * 365 * 366)` — use `f64`?
    // Keep it 100% integer exact via `i128` using denominator `1_000_000 * common_den` (`360/365/366`).
    let mut acc_360 = 0i128;
    let mut acc_365 = 0i128;
    let mut acc_366 = 0i128;
    let mut acc_other_f64 = 0.0f64;
    let last_due = report.bills.last().and_then(|b| Ymd::parse(&b.due_date));
    let mut post_mat_360 = 0i128;
    let mut post_mat_365 = 0i128;
    let mut post_mat_366 = 0i128;
    let mut post_mat_other_f64 = 0.0f64;
    let is_monthly_or_semi = matches!(
        input.payment_frequency,
        crate::servicing::PaymentFrequency::Monthly
            | crate::servicing::PaymentFrequency::SemiMonthly
    );
    let base_anchor_day = input
        .due_day
        .or_else(|| input.first_due_date.as_deref().and_then(Ymd::parse).map(|d| d.day))
        .unwrap_or(start.day);
    let base_anchor_day =
        input.payment_frequency.month_end_due_day(input.convention, base_anchor_day, first_due_days(input));
    let first_due_daily = report.bills.first().and_then(|b| Ymd::parse(&b.due_date));
    let anchor_for_daily = if input.convention == DayCountConvention::Thirty360Us {
        Some(encode_us30_anchor(
            if is_monthly_or_semi { base_anchor_day } else { 0 },
            if is_monthly_or_semi {
                us30_period_clamps_31st(start, first_due_daily, base_anchor_day)
            } else {
                base_anchor_day >= 30
            },
        ))
    } else {
        is_monthly_or_semi.then_some(base_anchor_day)
    };
    let mut anchor_transitions: Vec<(Ymd, u8)> = Vec::new();
    if is_monthly_or_semi {
        let encode_daily = |from: Ymd, due: Option<Ymd>, day: u8| -> u8 {
            if input.convention == DayCountConvention::Thirty360Us {
                encode_us30_anchor(day, us30_period_clamps_31st(from, due, day))
            } else {
                day
            }
        };
        let mut moved_daily: std::collections::HashMap<Ymd, u8> = std::collections::HashMap::new();
        for ch in &input.changes {
            if let ServicingChange::DueDate {
                effective_date,
                entered_date,
                due_date,
                new_due_date,
                due_day,
                ..
            } = ch
            {
                let known = entered_date
                    .as_deref()
                    .is_none_or(|ed| Ymd::parse(ed).is_some_and(|d| d <= snapshot));
                if let (Some(eff_d), Some(td), Some(new_d)) = (
                    Ymd::parse(effective_date),
                    Ymd::parse(due_date),
                    Ymd::parse(new_due_date),
                ) {
                    if known && eff_d <= snapshot && td >= eff_d {
                        moved_daily.insert(new_d, due_day.unwrap_or(new_d.day));
                    }
                }
            }
        }
        let dues_daily: Vec<Ymd> = report
            .bills
            .iter()
            .filter_map(|b| Ymd::parse(&b.due_date))
            .collect();
        let (days_daily, post_a_daily) =
            period_due_days(input, &dues_daily, 0, base_anchor_day, base_anchor_day, &moved_daily);
        if dues_daily.is_empty() {
            if let Some(a0) = anchor_for_daily {
                anchor_transitions.push((start, a0));
            }
        } else {
            let mut prev_code: Option<u8> = None;
            for (k, (&due, day)) in dues_daily.iter().zip(days_daily.iter().copied()).enumerate() {
                let from = if k == 0 { start } else { dues_daily[k - 1] };
                let c = encode_daily(from, Some(due), day);
                if prev_code != Some(c) {
                    anchor_transitions.push((from, c));
                    prev_code = Some(c);
                }
            }
            let last_d = *dues_daily.last().unwrap();
            let post_code = encode_daily(last_d, None, post_a_daily);
            if prev_code != Some(post_code) {
                anchor_transitions.push((last_d, post_code));
            }
        }
    }
    let ppy_for_daily = input.payment_frequency.periods_per_year_u32();
    while cur < snapshot {
        if let Some(delta) = delta_by_day.get(&cur) {
            bal = (bal + *delta).max(0);
        }
        let next = cur.add_days(1);
        let anc_here = anchor_transitions
            .iter()
            .rev()
            .find(|&&(d, _)| d <= cur)
            .map(|&(_, c)| c)
            .or(anchor_for_daily);
        let (num, den) = if input.convention == DayCountConvention::ActualActualIcma {
            // Independent non-circular ICMA single-day oracle (#205): never calls year_fraction_icma.
            if ppy_for_daily == 52 || ppy_for_daily == 26 {
                (1i128, 364i128)
            } else {
                let anc = anc_here.unwrap_or(start.day).clamp(1, 31);
                let cur_dim = crate::date::days_in_month(cur.year, cur.month);
                let cur_b = Ymd::new(cur.year, cur.month, anc.min(cur_dim)).unwrap_or(cur);
                let shifted_boundary = |year: i32, month: u8, delta: i32| -> Option<Ymd> {
                    let total = year.checked_mul(12)?.checked_add(month as i32 - 1)?.checked_add(delta)?;
                    let y = total.div_euclid(12);
                    if !(1..=9999).contains(&y) {
                        return None;
                    }
                    let m = (total.rem_euclid(12) + 1) as u8;
                    let d = anc.min(crate::date::days_in_month(y, m));
                    Ymd::new(y, m, d)
                };
                let period_days = if cur < cur_b {
                    shifted_boundary(cur.year, cur.month, -1)
                        .map(|prev_b| prev_b.days_between(cur_b))
                        .unwrap_or(cur_dim as i64)
                } else {
                    shifted_boundary(cur.year, cur.month, 1)
                        .map(|next_b| cur_b.days_between(next_b))
                        .unwrap_or(cur_dim as i64)
                }
                .max(1) as i128;
                (1i128, 12i128 * period_days)
            }
        } else {
            crate::calendar::year_fraction_with_anchor(
                cur,
                next,
                input.convention,
                anc_here,
                ppy_for_daily,
            )
        };
        if bal > 0 && num > 0 && den > 0 {
            let term = (bal as i128) * (rate_m as i128) * num;
            match den {
                360 => {
                    acc_360 += term;
                    if last_due.is_some_and(|ld| cur >= ld) {
                        post_mat_360 += term;
                    }
                }
                365 => {
                    acc_365 += term;
                    if last_due.is_some_and(|ld| cur >= ld) {
                        post_mat_365 += term;
                    }
                }
                366 => {
                    acc_366 += term;
                    if last_due.is_some_and(|ld| cur >= ld) {
                        post_mat_366 += term;
                    }
                }
                _ => {
                    let contrib = (term as f64) / ((den as f64) * 1_000_000.0);
                    acc_other_f64 += contrib;
                    if last_due.is_some_and(|ld| cur >= ld) {
                        post_mat_other_f64 += contrib;
                    }
                }
            }
        }
        cur = next;
    }
    let total_daily_cents = ((acc_360 as f64) / (360.0 * 1_000_000.0)
        + (acc_365 as f64) / (365.0 * 1_000_000.0)
        + (acc_366 as f64) / (366.0 * 1_000_000.0)
        + acc_other_f64)
        .round() as i64;
    let post_mat_daily_cents = ((post_mat_360 as f64) / (360.0 * 1_000_000.0)
        + (post_mat_365 as f64) / (365.0 * 1_000_000.0)
        + (post_mat_366 as f64) / (366.0 * 1_000_000.0)
        + post_mat_other_f64)
        .round() as i64;
    let actual_total_int = s
        .total_paid_interest_cents
        .saturating_add(s.accrued_interest_to_snapshot_cents)
        .saturating_sub(s.unearned_interest_paid_cents);

    match input.billing_model {
        BillingModel::DailySimpleInterest => {
            let tol = 3i64.max(applied_deposits + report.bills.len() as i64 + 2);
            if (actual_total_int - total_daily_cents).abs() > tol {
                return (
                    false,
                    format!(
                        "Independent day-by-day DSI accrual sanity check failed: actual total interest {}¢ vs daily {}¢ (tol ±{}¢).",
                        actual_total_int, total_daily_cents, tol
                    ),
                );
            }
        }
        BillingModel::Amortized | BillingModel::MonthlyOnBalance => {
            // Post-maturity killer (#141): when snapshot is strictly after the last due date,
            // verify that post-maturity accrual wasn't wiped out!
            if post_mat_daily_cents > 25 && actual_total_int + (applied_deposits + report.bills.len() as i64 + 25) < total_daily_cents {
                // A bill's interest, but never more than the lowest balance held in its month would earn (#159):
                // principal paid early lowers every later month, while bills keep listing the contract schedule.
                // Exclude the final bill because post-maturity interest is already appended to `bills.last()`.
                let mut sched_int = 0i64;
                let mut held = input.principal_cents;
                let mut from = start;
                let mut moves = delta_by_day.iter().peekable();
                for b in &report.bills[..report.bills.len().saturating_sub(1)] {
                    let Some(due) = Ymd::parse(&b.due_date) else {
                        continue;
                    };
                    let mut lowest = held;
                    while let Some((_, &delta)) = moves.next_if(|&(&d, _)| d < due) {
                        held = (held + delta).max(0);
                        lowest = lowest.min(held);
                    }
                    let (num, den) = crate::calendar::year_fraction_with_anchor(
                        from,
                        due,
                        input.convention,
                        anchor_for_daily,
                        ppy_for_daily,
                    );
                    let earned = if den > 0 {
                        ((lowest as i128) * (rate_m as i128) * num / (den * 1_000_000)) as i64
                    } else {
                        0
                    };
                    sched_int = sched_int.saturating_add(b.scheduled_interest_cents.min(earned));
                    from = due;
                }
                let floor_int = sched_int.saturating_add(post_mat_daily_cents).saturating_sub(applied_deposits * 2 + report.bills.len() as i64 * 3 + 25);
                if actual_total_int < floor_int && s.remaining_principal_cents > 0 {
                    return (
                        false,
                        format!(
                            "Independent post-maturity day-by-day accrual sanity check failed: actual total interest {}¢ < expected floor {}¢ (postMatDaily={}¢).",
                            actual_total_int, floor_int, post_mat_daily_cents
                        ),
                    );
                }
            }
        }
    }
    (true, String::new())
}

trait AccrualSuspendedCheckExt {
    fn accrual_suspended_from_opening_check(&self) -> bool;
}

impl AccrualSuspendedCheckExt for ServicingLoanInput {
    fn accrual_suspended_from_opening_check(&self) -> bool {
        self.opening.as_ref().is_some_and(|o| o.accrual_suspended)
    }
}

#[cfg(kani)]
mod kani_proofs {
    use super::*;
    use crate::calendar::days_30e_360;

    fn assert_rounding_bracket(mode: RoundingMode) {
        let num: i16 = kani::any();
        let den: u8 = kani::any();
        kani::assume((-128..=128).contains(&num));
        kani::assume((1..=32).contains(&den));

        let floor_v = round_rational(num as i128, den as i128, RoundingMode::RoundFloor);
        let ceil_v = round_rational(num as i128, den as i128, RoundingMode::RoundCeil);
        assert!(ceil_v >= floor_v);
        assert!(ceil_v - floor_v <= 1);

        let r = round_rational(num as i128, den as i128, mode);
        assert!(r >= floor_v && r <= ceil_v);
    }

    #[kani::proof]
    fn kani_prove_rounding_directed_modes() {
        assert_rounding_bracket(RoundingMode::RoundUp);
        assert_rounding_bracket(RoundingMode::RoundDown);
        assert_rounding_bracket(RoundingMode::RoundCeil);
        assert_rounding_bracket(RoundingMode::RoundFloor);
    }

    #[kani::proof]
    fn kani_prove_rounding_half_modes() {
        assert_rounding_bracket(RoundingMode::RoundHalfUp);
        assert_rounding_bracket(RoundingMode::RoundHalfDown);
        assert_rounding_bracket(RoundingMode::RoundHalfEven);
        assert_rounding_bracket(RoundingMode::RoundHalfOdd);
    }

    #[kani::proof]
    fn kani_prove_rounding_half_directed_and_parity_modes() {
        assert_rounding_bracket(RoundingMode::RoundHalfCeil);
        assert_rounding_bracket(RoundingMode::RoundHalfFloor);
        assert_rounding_bracket(RoundingMode::RoundToEven);
        assert_rounding_bracket(RoundingMode::RoundToOdd);
    }

    #[kani::proof]
    fn kani_prove_30e360_interval_additivity() {
        let y1: i32 = kani::any();
        let y2: i32 = kani::any();
        let y3: i32 = kani::any();
        let m1: u8 = kani::any();
        let m2: u8 = kani::any();
        let m3: u8 = kani::any();
        let day1: u8 = kani::any();
        let day2: u8 = kani::any();
        let day3: u8 = kani::any();
        kani::assume((2024..=2025).contains(&y1) && (2024..=2025).contains(&y2) && (2024..=2025).contains(&y3));
        kani::assume((1..=12).contains(&m1) && (1..=12).contains(&m2) && (1..=12).contains(&m3));
        kani::assume((1..=31).contains(&day1) && (1..=31).contains(&day2) && (1..=31).contains(&day3));
        let (Some(d1), Some(d2), Some(d3)) = (Ymd::new(y1, m1, day1), Ymd::new(y2, m2, day2), Ymd::new(y3, m3, day3)) else {
            return;
        };
        kani::assume(d1 <= d2 && d2 <= d3);
        assert_eq!(days_30e_360(d1, d2) + days_30e_360(d2, d3), days_30e_360(d1, d3));
    }

    #[kani::proof]
    #[kani::unwind(4)]
    fn kani_prove_fixed_monthly_principal_conservation() {
        let principal: i64 = kani::any();
        let bps: i64 = kani::any();
        kani::assume((100..=1_000).contains(&principal));
        kani::assume((0..=1200).contains(&bps));

        let start = Ymd::new(2025, 1, 1).unwrap();
        assert!(verify_fixed_schedule_conservation(start, principal, bps, 1));
        assert!(verify_fixed_schedule_conservation(start, principal, bps, 2));
    }
}
