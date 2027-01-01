use super::*;
use crate::calendar::{
    days_30u_360_anchored, days_across_anchors, days_between_convention, encode_us30_anchor,
    resolve_rate_millionths, us30_period_clamps_31st, us30_rest_clamps_31st, year_fraction,
    year_fraction_icma, DayCountConvention,
};
use crate::date::Ymd;
use crate::dsi::accrue_across_rates_and_anchors;
use crate::rounding::{round_rational, RoundingMode};
use crate::servicing::{
    build_effective_rate_timeline, AllocationStrategy, BillingModel, ModifyUnpaidInterestRule,
    PaymentFrequency, ServicingChange, ServicingEvaluationReport, ServicingLoanInput,
};

pub fn verify_servicing_report_invariants(
    input: &ServicingLoanInput,
    report: &ServicingEvaluationReport,
) -> Result<ProofCertificateV1, String> {
    let merged_input = crate::servicing::with_pending_changes(input);
    let input: &ServicingLoanInput = &merged_input;
    let mut invariants = Vec::new();
    let mut skipped_checks: Vec<String> = Vec::new();
    let mut open_bills_replay_ran_outer = false;
    let s = &report.summary;

    // 1. Identity, snapshotDate, include completeness (#251, #256) & closingSnapshot integrity:
    let mut bill_conservation_ok = true;
    let mut bill_fail_detail = String::new();
    if report.loan_id != input.id {
        bill_conservation_ok = false;
        bill_fail_detail = format!(
            "Report loanId ({}) does not match input id ({}).",
            report.loan_id, input.id
        );
    } else if report.snapshot_date != input.snapshot_date {
        bill_conservation_ok = false;
        bill_fail_detail = format!(
            "Report snapshotDate ({}) does not match input snapshotDate ({}).",
            report.snapshot_date, input.snapshot_date
        );
    } else if let Some(ref inc) = input.include {
        use crate::servicing::ServicingReportSection as S;
        let missing: Vec<&str> = [
            (S::Summary, "SUMMARY"),
            (S::Highlights, "HIGHLIGHTS"),
            (S::Tila, "TILA"),
            (S::Bills, "BILLS"),
            (S::DepositTraces, "DEPOSIT_TRACES"),
            (S::ClosingSnapshot, "CLOSING_SNAPSHOT"),
        ]
        .into_iter()
        .filter(|(sec, _)| !inc.contains(sec))
        .map(|(_, name)| name)
        .collect();
        if !missing.is_empty() {
            bill_conservation_ok = false;
            bill_fail_detail = format!(
                "Cannot verify partial report missing required section(s): {} (#251).",
                missing.join(", ")
            );
        }
    }
    if bill_conservation_ok {
        let cs = &report.closing_snapshot;
        if cs.as_of != input.snapshot_date {
            bill_conservation_ok = false;
            bill_fail_detail = format!(
                "closingSnapshot.asOf ({}) does not match input snapshotDate ({}).",
                cs.as_of, input.snapshot_date
            );
        } else if cs.principal_cents < 0
            || cs.unpaid_fees_cents != s.unpaid_fees_cents
            || cs.set_aside_cents != s.set_aside_cents
            || cs.unallocated_overpayment_cents != s.unallocated_overpayment_cents
        {
            bill_conservation_ok = false;
            bill_fail_detail = format!(
                "closingSnapshot mismatch: principal={}¢, unpaidFees={}¢ (summary {}¢), setAside={}¢ (summary {}¢), unallocatedOverpayment={}¢ (summary {}¢).",
                cs.principal_cents,
                cs.unpaid_fees_cents,
                s.unpaid_fees_cents,
                cs.set_aside_cents,
                s.set_aside_cents,
                cs.unallocated_overpayment_cents,
                s.unallocated_overpayment_cents
            );
        } else if report.highlights.is_paid_in_full {
            if cs.principal_cents != 0 || cs.payments_left != 0 || !cs.unpaid_bills.is_empty() {
                bill_conservation_ok = false;
                bill_fail_detail = format!(
                    "Paid-in-full closingSnapshot must be empty/zero (principal={}¢, paymentsLeft={}, unpaidBills={}).",
                    cs.principal_cents, cs.payments_left, cs.unpaid_bills.len()
                );
            }
        } else if !report.highlights.is_canceled {
            let snap_opt = Ymd::parse(&input.snapshot_date);
            let future_prepaid_prin_cap: i64 = if input.billing_model == BillingModel::Amortized {
                report
                    .bills
                    .iter()
                    .filter(|b| {
                        matches!((Ymd::parse(&b.due_date), snap_opt), (Some(bd), Some(sd)) if bd > sd)
                    })
                    .map(|b| b.paid_principal_cents)
                    .fold(0i64, i64::saturating_add)
            } else {
                0
            };
            // An interest-only bill that goes down gives its money to the principal of a later bill. That isn't in
            // `remainingPrincipalCents` yet, but the next `opening` needs it (#119, #164). It is the interest that was
            // paid and is on no bill any more.
            let paid_ahead = input.opening.as_ref().map_or(0, |o| {
                if o.interest_only_periods_left.is_some_and(|n| n > 0)
                    || o.prepaid_future_periods.iter().any(|p| p.interest_only)
                {
                    o.paid_ahead_cents.max(0)
                } else {
                    0
                }
            });
            let prepaid_io_int = input.opening.as_ref().map_or(0, |o| {
                o.prepaid_future_periods
                    .iter()
                    .filter(|p| p.interest_only)
                    .map(|p| p.paid_interest_cents.max(0))
                    .fold(0i64, i64::saturating_add)
            });
            let has_interest_only = input.interest_only_periods > 0
                || input.opening.as_ref().is_some_and(|o| {
                    o.interest_only_periods_left.is_some_and(|n| n > 0)
                        || o.prepaid_future_periods.iter().any(|p| p.interest_only)
                });
            let io_moved: i64 = if input.billing_model == BillingModel::Amortized && has_interest_only {
                let on_bills = report
                    .bills
                    .iter()
                    .map(|b| b.paid_interest_cents)
                    .fold(0i64, i64::saturating_add);
                s.total_paid_interest_cents
                    .saturating_add(paid_ahead)
                    .saturating_add(prepaid_io_int)
                    .saturating_sub(on_bills)
                    .max(0)
            } else {
                0
            };
            let max_cs_prin = s
                .remaining_principal_cents
                .saturating_add(future_prepaid_prin_cap);
            let cs_prin_ok = if input.billing_model == BillingModel::Amortized {
                cs.principal_cents >= s.remaining_principal_cents.saturating_sub(io_moved)
                    && cs.principal_cents <= max_cs_prin
            } else {
                cs.principal_cents == s.remaining_principal_cents
            };
            if !cs_prin_ok {
                bill_conservation_ok = false;
                bill_fail_detail = format!(
                    "closingSnapshot.principalCents ({}¢) inconsistent with remainingPrincipalCents ({}¢, max allowed {}¢).",
                    cs.principal_cents, s.remaining_principal_cents, max_cs_prin
                );
            } else if let Some(sd) = snap_opt {
                let cs_unpaid_prin_sum: i64 = cs
                    .unpaid_bills
                    .iter()
                    .filter_map(|u| u.remaining_principal_cents)
                    .fold(0i64, i64::saturating_add);
                // Money set aside is on the bills as well (#292).
                if cs_unpaid_prin_sum > cs.principal_cents.saturating_add(cs.set_aside_cents) {
                    bill_conservation_ok = false;
                    bill_fail_detail = format!(
                        "closingSnapshot.unpaidBills remainingPrincipal sum ({}¢) exceeds closingSnapshot.principalCents ({}¢) + setAsideCents ({}¢) (#270).",
                        cs_unpaid_prin_sum, cs.principal_cents, cs.set_aside_cents
                    );
                } else if let Some(bad) = cs.unpaid_bills.iter().find(|u| {
                    u.remaining_cents <= 0
                        || !Ymd::parse(&u.due_date).is_some_and(|d| d <= sd)
                        || u.original_total_due_cents
                            .is_some_and(|orig| orig < u.remaining_cents || orig > crate::MAX_MONETARY_CENTS)
                }) {
                    bill_conservation_ok = false;
                    bill_fail_detail = format!(
                        "closingSnapshot.unpaidBills entry due {} (remaining {}¢, originalTotalDue {:?}) is invalid for snapshotDate {}.",
                        bad.due_date, bad.remaining_cents, bad.original_total_due_cents, input.snapshot_date
                    );
                } else if (cs.principal_cents > 0 || cs.set_aside_cents > 0)
                    && cs.payments_left == 0
                    && cs.next_due_date.trim().is_empty()
                    && report.bills.iter().any(|b| Ymd::parse(&b.due_date).is_some_and(|d| d > sd))
                {
                    // #299: Reject dropping future bills with `paymentsLeft: 0` while principal/set-aside remains.
                    // Post-maturity advances (no future bills exist on the loan) stay valid.
                    bill_conservation_ok = false;
                    bill_fail_detail = format!(
                        "closingSnapshot reports paymentsLeft=0 and empty nextDueDate while {}¢ principal + {}¢ setAside remain and future bills exist (#299).",
                        cs.principal_cents, cs.set_aside_cents
                    );
                }
            }
        }
    }
    // `AMORTIZED`: a payoff gives back interest that was paid ahead, also when that was before the hand-over.
    let interest_paid_before_opening: i64 = input
        .opening
        .as_ref()
        .filter(|_| input.billing_model == BillingModel::Amortized)
        .map_or(0, |o| {
            o.prepaid_future_periods
                .iter()
                .map(|p| p.paid_interest_cents.max(0))
                .fold(o.paid_ahead_cents.max(0), i64::saturating_add)
        });
    // #339: Allow negative totalPaidInterestCents after a payoff-credit was applied and a subsequent
    // forward cash refund or post-payoff advance reopened the loan (zero for ordinary loans so #150
    // tamper killers still fail closed).
    let has_reopen_event = input.deposits.iter().any(|d| {
        d.active
            && (d.is_adhoc_refund
                || d.refunds
                    .iter()
                    .any(|r| r.mode != crate::servicing::RefundMode::BackdatedReversal))
    }) || input.balance_modifications.iter().any(|bm| bm.amount_cents > 0);
    let has_int_credit_source = input.interest_adjustments.iter().any(|a| a.amount_cents < 0)
        || input
            .changes
            .iter()
            .any(|c| matches!(c, ServicingChange::Forgive { .. }))
        || input
            .opening
            .as_ref()
            .is_some_and(|o| o.unpaid_interest_cents < 0);
    let reopened_credit_cap: i64 = if has_reopen_event && has_int_credit_source {
        let adj_sum: i64 = input
            .interest_adjustments
            .iter()
            .filter(|a| a.amount_cents < 0)
            .map(|a| a.amount_cents.saturating_neg())
            .fold(0i64, i64::saturating_add);
        let forg_sum: i64 = input
            .changes
            .iter()
            .filter_map(|c| match c {
                ServicingChange::Forgive { interest_cents, .. } => Some((*interest_cents).max(0)),
                _ => None,
            })
            .fold(0i64, i64::saturating_add);
        let open_cr = input
            .opening
            .as_ref()
            .map_or(0, |o| (-o.unpaid_interest_cents).max(0));
        adj_sum.saturating_add(forg_sum).saturating_add(open_cr)
    } else {
        0
    };
    // 1b. Bill-level conservation & non-negative / non-wrapped monetary invariant:
    if !bill_conservation_ok {
        // Already failed identity, include completeness, or closingSnapshot check above.
    } else if s.regular_payment_cents < 0
        || s.remaining_principal_cents < 0
        || s.total_scheduled_interest_cents < 0
        || s.total_scheduled_fees_cents < 0
        || s.total_paid_cents < 0
        || s.total_paid_principal_cents < 0
        || s.total_paid_interest_cents
            < -s.unused_interest_credit_cents
                .saturating_add(s.unearned_interest_paid_cents)
                .saturating_add(interest_paid_before_opening)
                .saturating_add(reopened_credit_cap)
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
        || s.written_off_small_balance_cents > input.small_balance_cents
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
    // #161, #236, #240, #241, #245 & #246: Verify delinquencyThresholdCents / delinquencyThresholdPctBps,
    // canonical summary.maturityDate, maturedBalanceCents, zero-tolerance DPD, post-maturity
    // non-forgiveness, and highlights DPD consistency.
    let term_last_due_opt = report.bills.last().and_then(|b| Ymd::parse(&b.due_date));
    let snap_d_opt_global = Ymd::parse(&input.snapshot_date);
    if bill_conservation_ok && !report.highlights.is_canceled && !report.bills.is_empty() {
        let expected_maturity_date = report.bills.last().map(|b| b.due_date.clone());
        if s.maturity_date != expected_maturity_date {
            bill_conservation_ok = false;
            bill_fail_detail = format!(
                "summary.maturityDate ({:?}) != term's last due date ({:?}).",
                s.maturity_date, expected_maturity_date
            );
        }
    }
    if bill_conservation_ok {
        let expected_matured = if !report.highlights.is_paid_in_full
            && !report.highlights.is_canceled
            && s.payoff_quote_cents > 0
            && matches!((term_last_due_opt, snap_d_opt_global), (Some(ld), Some(sd)) if ld < sd)
        {
            s.payoff_quote_cents
        } else {
            0
        };
        if report.highlights.matured_balance_cents != expected_matured {
            bill_conservation_ok = false;
            bill_fail_detail = format!(
                "highlights.maturedBalanceCents ({}¢) != expected ({}¢).",
                report.highlights.matured_balance_cents, expected_matured
            );
        }
    }
    if bill_conservation_ok && !report.highlights.is_paid_in_full && !report.bills.is_empty() {
        let is_all_due_amort = input.billing_model == BillingModel::Amortized
            && input.waterfall_scope == Some(crate::servicing::WaterfallScope::AllDueBills);
        let snap_d_opt = snap_d_opt_global;
        let has_same_day_reopen = snap_d_opt.is_some_and(|snap_d| {
            input.deposits.iter().any(|d| {
                d.returned_date.as_deref().and_then(Ymd::parse) == Some(snap_d)
                    || d.refunds.iter().any(|r| Ymd::parse(&r.effective_date) == Some(snap_d))
                    || (d.active && d.is_adhoc_refund && Ymd::parse(&d.effective_date) == Some(snap_d))
            }) || input.balance_modifications.iter().any(|bm| {
                bm.amount_cents > 0 && Ymd::parse(&bm.effective_date) == Some(snap_d)
            }) || input.opening.as_ref().is_some_and(|op| {
                op.unpaid_bills.iter().any(|ub| {
                    ub.past_due_since.as_deref().and_then(Ymd::parse) == Some(snap_d)
                })
            })
        });
        let pct_rem = input.delinquency_threshold_pct_bps.map(|p| {
            crate::servicing::pct_rule_status_remaining(&report.bills, p, input.opening.as_ref(), 0, None)
        });
        let last_nz_inv = report.bills.iter().rposition(|b| b.total_due_cents > 0);
        let zero_tol = input.delinquency_threshold_cents == 0
            && input.delinquency_threshold_pct_bps.is_none();
        if !is_all_due_amort || pct_rem.is_some() {
            for (i, b) in report.bills.iter().enumerate() {
                // Skip reverse check on the term's last bill past maturity for DSI/MOB where
                // post-maturity interest inflates b.total_due_cents above the contractual due-date
                // total (#241.1, #246 / ADR 0016).
                let due_d_opt = Ymd::parse(&b.due_date);
                let is_term_last = i + 1 == report.bills.len();
                if is_term_last
                    && matches!(
                        input.billing_model,
                        BillingModel::DailySimpleInterest | BillingModel::MonthlyOnBalance
                    )
                    && matches!((due_d_opt, snap_d_opt), (Some(dd), Some(sd)) if dd < sd)
                {
                    continue;
                }
                let base_for_limit = if input.delinquency_threshold_pct_bps.is_some() {
                    crate::servicing::bill_pct_rule_base(b, input.opening.as_ref())
                } else {
                    b.total_due_cents
                };
                let delinq_limit = crate::servicing::bill_delinquency_limit_cents(
                    input.delinquency_threshold_cents,
                    input.delinquency_threshold_pct_bps,
                    base_for_limit,
                );
                let eff_rem = match &pct_rem {
                    Some(pr) => {
                        let v = pr.get(i).copied().unwrap_or(b.remaining_due_cents);
                        if Some(i) == last_nz_inv { v } else { b.remaining_due_cents.min(v) }
                    }
                    None => b.remaining_due_cents,
                };
                if eff_rem <= delinq_limit
                    && (b.days_past_due != 0 || b.status == "PAST_DUE")
                {
                    bill_conservation_ok = false;
                    bill_fail_detail = format!(
                        "Bill #{} effectiveRemaining ({}¢, raw {}¢) <= delinquencyLimit ({}¢) must have daysPastDue=0 and status!=PAST_DUE (got dpd={}, status={}).",
                        b.bill_no, eff_rem, b.remaining_due_cents, delinq_limit, b.days_past_due, b.status
                    );
                    break;
                }
            }
        }
        // #246: With zero tolerance, any unpaid bill strictly past its due date must have
        // daysPastDue > 0 (unless reopened on snapshot_date itself).
        if bill_conservation_ok && zero_tol && !is_all_due_amort && !report.highlights.is_canceled && !has_same_day_reopen {
            if let Some(snap_d) = snap_d_opt {
                for b in &report.bills {
                    if b.remaining_due_cents > 0 {
                        if let Some(due_d) = Ymd::parse(&b.due_date) {
                            if due_d < snap_d && b.days_past_due == 0 {
                                bill_conservation_ok = false;
                                bill_fail_detail = format!(
                                    "Zero-tolerance unpaid bill #{} ({}¢ left, due {}) must have daysPastDue > 0 on {}.",
                                    b.bill_no, b.remaining_due_cents, b.due_date, input.snapshot_date
                                );
                                break;
                            }
                        }
                    }
                }
            }
        }
        // #240 / #245 / ADR 0016 Post-maturity non-forgiveness law: an open non-canceled loan
        // strictly past its canonical maturityDate (term's last due date) whose principal (+ set-aside)
        // exceeds the tolerance upper bound must show daysPastDue > 0 (unless reopened on
        // snapshot_date or satisfied in full at handoff).
        if bill_conservation_ok && !report.highlights.is_canceled {
            if let (Some(term_last_due), Some(snap_d)) = (term_last_due_opt, snap_d_opt) {
                let last_i = report.bills.len() - 1;
                if term_last_due < snap_d && !has_same_day_reopen {
                    let prin_owed = s
                        .remaining_principal_cents
                        .saturating_add(s.set_aside_cents);
                    let base_total = if report.bills[last_i].scheduled_principal_cents == 0
                        && report.bills[last_i].total_paid_cents == 0
                    {
                        report.bills[..last_i]
                            .iter()
                            .rev()
                            .find(|b| b.total_due_cents > 0)
                            .map_or(
                                crate::servicing::bill_pct_rule_base(&report.bills[last_i], input.opening.as_ref()),
                                |b| crate::servicing::bill_pct_rule_base(b, input.opening.as_ref()),
                            )
                    } else {
                        crate::servicing::bill_pct_rule_base(&report.bills[last_i], input.opening.as_ref())
                    };
                    let tol_upper = crate::servicing::bill_delinquency_limit_cents(
                        input.delinquency_threshold_cents,
                        input.delinquency_threshold_pct_bps,
                        base_total,
                    );
                    let opening_all_sat = input.opening.as_ref().is_some_and(|op| {
                        !op.unpaid_bills.is_empty()
                            && op.unpaid_bills.iter().all(|ub| ub.delinquency_satisfied == Some(true))
                            && prin_owed
                                <= op
                                    .unpaid_bills
                                    .iter()
                                    .map(|ub| ub.remaining_cents.max(0))
                                    .fold(0i64, i64::saturating_add)
                    });
                    if !opening_all_sat
                        && prin_owed > tol_upper
                        && prin_owed > input.small_balance_cents
                        && report.highlights.days_past_due == 0
                    {
                        bill_conservation_ok = false;
                        bill_fail_detail = format!(
                            "Post-maturity non-forgiveness violated: principal+setAside ({}¢) > tolerance ({}¢) on {} after last due {}, yet daysPastDue=0.",
                            prin_owed, tol_upper, input.snapshot_date, report.bills[last_i].due_date
                        );
                    }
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
                    let is_due_before_snap = Ymd::parse(&b.due_date).is_some_and(|d| d < snap_d);
                    if !is_due_before_snap {
                        b.paid_interest_cents.saturating_add(b.paid_principal_cents)
                    } else if b.paid_fees_cents > 0 {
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
    let mut dated_fee_gap_cap_outer = 0i64;
    if bill_conservation_ok && total_slice_gap > 0 {
        // A bill that asks nothing any more gets its own fee on top: the regular amount paid it before it opened,
        // or a known re-age / MODIFY(pastDueBills: CLEAR) dropped it (#374, #375).
        let as_known_drop = input
            .as_known_on_date
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .and_then(Ymd::parse);
        let dropped_on = |due: &str| {
            input
                .changes
                .iter()
                .filter(|c| {
                    let known = match (
                        as_known_drop,
                        c.entered_date().as_deref().filter(|s| !s.trim().is_empty()),
                    ) {
                        (Some(ak), Some(s)) => Ymd::parse(s).is_none_or(|d| d <= ak),
                        _ => true,
                    };
                    known
                        && matches!(
                            c,
                            ServicingChange::ReAge { .. }
                                | ServicingChange::Modify {
                                    past_due_bills: crate::servicing::ModifyPastDueBillsRule::Clear,
                                    ..
                                }
                        )
                        && c.effective_date() >= due
                        && c.effective_date() <= input.snapshot_date.as_str()
                })
                .map(|c| c.effective_date())
                .min()
        };
        let early_bill_fees: i64 = report
            .bills
            .iter()
            .map(|b| {
                let own_fees = b.paid_fees_cents.max(0);
                let on_top = b
                    .total_paid_cents
                    .saturating_sub(b.total_due_cents)
                    .clamp(0, own_fees);
                let after_drop: i64 = dropped_on(&b.due_date).map_or(0, |day| {
                    b.payments
                        .iter()
                        .filter(|p| p.effective_date.as_str() >= day)
                        .map(|p| p.allocated_fees_cents)
                        .fold(0i64, i64::saturating_add)
                });
                on_top.max(after_drop.clamp(0, own_fees))
            })
            .fold(0i64, i64::saturating_add);
        let dated_fee_gap_cap = if input.fees_count_toward_delinquency {
            0
        } else {
            s.total_paid_fees_cents
                .saturating_sub(sum_bill_paid_fees)
                .max(0)
                .saturating_add(early_bill_fees)
        };
        dated_fee_gap_cap_outer = dated_fee_gap_cap;
        let opening_paid_ahead_cap = input
            .opening
            .as_ref()
            .map(|o| {
                let prepaid_io = if input.billing_model == BillingModel::Amortized {
                    o.prepaid_future_periods
                        .iter()
                        .filter(|p| p.interest_only)
                        .map(|p| p.paid_interest_cents.max(0))
                        .fold(0i64, i64::saturating_add)
                } else {
                    0
                };
                o.paid_ahead_cents.max(0).saturating_add(prepaid_io)
            })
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
        && (dated_fee_gap_cap_outer > 0
            || report.deposit_traces.iter().any(|t| {
                t.active && t.applied_as_of_snapshot && {
                    let per_term: i64 = t.bill_allocations.iter().map(|a| a.allocated_fees_cents).sum();
                    t.allocated_fees_cents > per_term
                }
            }));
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
                    // After a near payoff only what it left bears interest, by the day, from its own day on (#49).
                    let np_settled: Vec<(Ymd, i64)> = report
                        .accrual_lines
                        .iter()
                        .filter(|l| l.note.as_deref() == Some("Amortized near-payoff settlement"))
                        .filter_map(|l| Ymd::parse(&l.to_date).map(|d| (d, l.principal_cents)))
                        .collect();
                    let np_before = np_settled.iter().copied().filter(|n| n.0 <= mv_eff).max_by_key(|n| n.0);
                    // The last bill then lists what came by the day (paying the list proves its amount). And after the last
                    // due date it also lists the interest paid since (#141).
                    let last_no = report.bills.iter().rev().find(|b| b.total_due_cents > 0).map(|b| b.bill_no);
                    let last_by_day = |b: &crate::servicing::ServicingBill| {
                        last_no == Some(b.bill_no) && !np_settled.is_empty()
                    };
                    let last_and_over = |b: &crate::servicing::ServicingBill| {
                        last_no == Some(b.bill_no)
                            && Ymd::parse(&b.due_date).zip(snap_opt).is_some_and(|(due, sn)| due < sn)
                    };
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
                            agreed.retain(|a| np_before.is_none_or(|n| a.0 >= n.0));
                            let (from, bal) = np_before.unwrap_or((prev_due, prev_bal));
                            let (mut pre_int, mut pre_bal, mut pre_from, mut anc, mut ran_agreed) =
                                (0i64, bal, from, anc_pre, false);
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
                                    // The payment that nearly closed the loan before the agreement is listed on this bill, with its interest for earlier days.
                                    let for_earlier_days = np_before.map_or(0, |n| {
                                        fb.payments
                                            .iter()
                                            .filter(|p| Ymd::parse(&p.effective_date).is_some_and(|d| d <= n.0))
                                            .map(|p| p.allocated_interest_cents)
                                            .fold(0i64, i64::saturating_add)
                                    });
                                    // No principal was left for the new plan: its bills bear no interest.
                                    let paid_off = report
                                        .deposit_traces
                                        .iter()
                                        .filter(|t| t.active && t.applied_as_of_snapshot)
                                        .filter_map(|t| {
                                            Ymd::parse(&t.effective_date).map(|d| (d, t.loan_principal_after_cents))
                                        })
                                        .rfind(|&(d, _)| d <= mv_eff)
                                        .is_some_and(|(paid, left)| {
                                            left == 0
                                                && !input.balance_modifications.iter().any(|m| {
                                                    is_known_chk(&m.entered_date)
                                                        && m.amount_cents > 0
                                                        && Ymd::parse(&m.effective_date)
                                                            .is_some_and(|d| d >= paid && d <= mv_eff)
                                                })
                                        });
                                    let mut fb_int = fb.scheduled_interest_cents - for_earlier_days;
                                    if last_and_over(fb) {
                                        fb_int = fb_int.min(exp);
                                    }
                                    let np_after_mv = report.accrual_lines.iter().any(|l| {
                                        l.note.as_deref() == Some("Amortized near-payoff settlement")
                                            && Ymd::parse(&l.to_date).is_some_and(|d| d >= mv_eff)
                                    });
                                    if np_after_mv || paid_off || last_by_day(fb) {
                                        // Near-payoff settlement legitimately collapses post-MODIFY balance and interest (#298.9).
                                    } else if forgive_in_post {
                                        if fb_int > exp.saturating_add(2) {
                                            bill_conservation_ok = false;
                                            bill_fail_detail = format!(
                                                "AMORTIZED post-MODIFY bill #{} interest ({}¢) exceeds pre+post ceiling ({}¢ = {}¢ + {}¢) (#189).",
                                                fb.bill_no, fb_int, exp, pre_int, post_int
                                            );
                                        }
                                    } else if has_dep_in_pre {
                                        if fb_int < post_int.saturating_sub(2)
                                            || fb_int > exp.saturating_add(2)
                                        {
                                            bill_conservation_ok = false;
                                            bill_fail_detail = format!(
                                                "AMORTIZED post-MODIFY bill #{} interest ({}¢) outside [post={}¢, pre+post={}¢] (#189).",
                                                fb.bill_no, fb_int, post_int, exp
                                            );
                                        }
                                    } else if max_released_int > 0 {
                                        let floor = pre_int
                                            .saturating_sub(max_released_int)
                                            .saturating_add(post_int)
                                            .saturating_sub(2);
                                        if fb_int < floor
                                            || fb_int > exp.saturating_add(2)
                                        {
                                            bill_conservation_ok = false;
                                            bill_fail_detail = format!(
                                                "AMORTIZED post-MODIFY bill #{} interest ({}¢) outside [floor={}¢, pre+post={}¢] with released prepaid interest cap {}¢ (#189).",
                                                fb.bill_no, fb_int, floor, exp, max_released_int
                                            );
                                        }
                                    } else if (fb_int - exp).abs() > 2 {
                                        bill_conservation_ok = false;
                                        bill_fail_detail = format!(
                                            "AMORTIZED post-MODIFY bill #{} interest ({}¢) disagrees with independent pre+post accrual ({}¢ = {}¢ + {}¢) (#189).",
                                            fb.bill_no, fb_int, exp, pre_int, post_int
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
                                    let more = sb.scheduled_interest_cents - exp_sub;
                                    if more.abs() > 2 && !last_by_day(sb) && !(more > 0 && last_and_over(sb)) {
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
                    && t.net_applied_cents == b.total_paid_cents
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
                            let paid_by_near_payoff = b.status == "PAID"
                                && b.remaining_due_cents == 0
                                && b.total_paid_cents > 0
                                && report.accrual_lines.iter().any(|l| {
                                    l.note.as_deref() == Some("Amortized near-payoff settlement")
                                        && Ymd::parse(&l.from_date)
                                            .is_some_and(|nd| nd >= eff && nd <= snap_d)
                                });
                            if bi < last_bill_idx
                                && !paid_by_near_payoff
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
                        BillingModel::MonthlyOnBalance if !input.credit_unused_days_on_payoff.is_on() => {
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
            // #148 & #350: Loan-level unallocated overpayment conservation (exact whenever no standalone ad-hoc overflow occurred).
            let opening_overpay = input
                .opening
                .as_ref()
                .map_or(0, |o| o.unallocated_overpayment_cents.max(0));
            let prepaid_overpay_credit = s
                .unearned_interest_paid_cents
                .saturating_sub(s.remaining_principal_cents)
                .saturating_sub(s.set_aside_cents)
                .max(0);
            let exp_overpay = sum_trace_excess
                .checked_add(prepaid_overpay_credit)
                .and_then(|v| v.checked_add(opening_overpay));
            if !has_adhoc_refund_in_traces && exp_overpay != Some(s.unallocated_overpayment_cents) {
                cash_ok = false;
                cash_detail = format!(
                    "Unallocated overpayment mismatch: traces excess ({}¢) + prepaid credit ({}¢) + opening overpay ({}¢) = {:?} != summary.unallocatedOverpaymentCents ({}¢).",
                    sum_trace_excess, prepaid_overpay_credit, opening_overpay, exp_overpay, s.unallocated_overpayment_cents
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
                            if input.opening.is_some() && opening_overpay == 0 {
                                adhoc_covered = false;
                            } else {
                                events.sort_by_key(|&(d, amt)| (d, if amt >= 0 { 0 } else { 1 }));
                                let mut cum = opening_overpay;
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
                            let expected_net = input_received
                                .checked_add(opening_overpay)
                                .and_then(|v| v.checked_sub(input_refunded));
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
    if cash_ok {
        let (rf_ok, rf_detail) = verify_partial_refund_split_conservation(input, report);
        if !rf_ok {
            cash_ok = false;
            cash_detail = rf_detail;
        }
    }
    if cash_ok {
        let (me_ok, me_detail) = verify_month_end_rollforward_conservation(input, report);
        if !me_ok {
            cash_ok = false;
            cash_detail = me_detail;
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
    // `AMORTIZED`: a rate or an advance after the hand-over changes the interest of a month that was paid before it, and so the
    // balance the next bill opens with. `opening.scheduledPrincipalCents` is still the balance from before.
    let base_sched_prin = match (&input.opening, report.bills.get(onboarding_unpaid_skip)) {
        (Some(o), Some(first)) if input.billing_model == BillingModel::Amortized && !o.prepaid_future_periods.is_empty() => {
            let as_of = Ymd::parse(&o.as_of);
            let ak_opt = input
                .as_known_on_date
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .and_then(Ymd::parse);
            let is_known_s = |ed: &Option<String>| -> bool {
                match (ak_opt, ed.as_deref().filter(|s| !s.trim().is_empty())) {
                    (Some(cutoff), Some(s)) => Ymd::parse(s).is_none_or(|d| d <= cutoff),
                    _ => true,
                }
            };
            let since = |day: &str| Ymd::parse(day).is_some_and(|d| as_of.is_some_and(|a| d > a));
            if input.changes.iter().any(|c| is_known_s(c.entered_date()) && since(c.effective_date()))
                || input.rate_overrides.iter().any(|ro| is_known_s(&ro.entered_date) && since(&ro.effective_date))
                || input.balance_modifications.iter().any(|m| is_known_s(&m.entered_date) && since(&m.effective_date))
            {
                first.opening_balance_cents
            } else {
                base_sched_prin
            }
        }
        _ => base_sched_prin,
    };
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
            || report.summary.written_off_small_balance_cents > 0
            || !input.interest_adjustments.is_empty()
            || (input.origination_fee_rebate_method
                != crate::servicing::OriginationFeeRebateMethod::None
                && input.origination_fee_cents > 0);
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
        let fee_displaced_prin: i64 = if input.billing_model == BillingModel::Amortized
            && !input.fees_count_toward_delinquency
        {
            report
                .bills
                .iter()
                .map(|b| b.late_fee_credit_cents.max(0))
                .fold(0i64, i64::saturating_add)
        } else {
            0
        };
        let prin_sum_ok = if opening_post_maturity
            || has_live_recalc
            || has_dsi_or_mob_timing_shift
        {
            true
        } else if amort_has_int_credit {
            expected_prin.is_some_and(|ep| sched_prin_sum >= ep || has_extra_or_forgive)
        } else if has_extra_or_forgive {
            expected_prin.is_some_and(|ep| sched_prin_sum <= ep.saturating_add(fee_displaced_prin))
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
        let closure_replay_eligible = !report.highlights.is_paid_in_full
            && !opening_post_maturity
            && !is_canceled_now
            && report.summary.payoff_quote_cents > 0
            && report.summary.payoff_quote_cents <= crate::MAX_MONETARY_CENTS
            && report.summary.held_early_payments_cents == 0
            && report.summary.written_off_small_balance_cents == 0
            && waterfall_covers_all;
        if closure_replay_eligible && open_bills.is_empty() {
            open_bills_replay_ran = true;
            if report.summary.payoff_quote_cents > report.summary.unpaid_fees_cents {
                open_bills_close_ok = false;
                open_bills_detail = format!(
                    "No open bills listed, yet payoffQuoteCents ({}¢) exceeds unpaidFeesCents ({}¢).",
                    report.summary.payoff_quote_cents, report.summary.unpaid_fees_cents
                );
            }
        } else if let (Some(sd), Some(lod)) = (snap_ymd, last_open_due) {
            if closure_replay_eligible {
                let mut replay = crate::servicing::as_known_on_day(input, sd);
                let end_d = lod.max(sd);
                replay.snapshot_date = end_d.to_iso();
                replay.small_balance_cents = 0;
                open_bills_replay_ran = true;
                let synthetic_start = replay.deposits.len();
                // Group all past-due/due-today open bills (`due_date <= sd`) into one combined
                // synthetic payment on `sd` so MOB `WHOLE` partial-month stub accrual matches the
                // reported payoff quote (ADR 0010, #241 comment 4).
                let mut due_on_sd_sum = 0i64;
                for b in &open_bills {
                    let pay_d = Ymd::parse(&b.due_date)
                        .map(|d| if d < sd { sd } else { d })
                        .unwrap_or(sd);
                    if pay_d == sd {
                        due_on_sd_sum = due_on_sd_sum.saturating_add(b.remaining_due_cents);
                    } else {
                        replay.deposits.push(crate::servicing::ServicingDeposit {
                            id: format!("__CERT_OPEN_CLOSE_{}", b.bill_no),
                            effective_date: pay_d.to_iso(),
                            amount_cents: b.remaining_due_cents,
                            active: true,
                            ..Default::default()
                        });
                    }
                }
                if due_on_sd_sum > 0 {
                    replay.deposits.push(crate::servicing::ServicingDeposit {
                        id: "__CERT_OPEN_CLOSE_DUE".into(),
                        effective_date: sd.to_iso(),
                        amount_cents: due_on_sd_sum,
                        active: true,
                        ..Default::default()
                    });
                }
                let has_agreement_on_sd = replay.changes.iter().any(|c| {
                    matches!(
                        c,
                        crate::servicing::ServicingChange::Modify { effective_date, .. }
                            | crate::servicing::ServicingChange::Frequency { effective_date, .. }
                            if Ymd::parse(effective_date) == Some(sd)
                    )
                });
                let has_due_open = open_bills
                    .iter()
                    .any(|b| Ymd::parse(&b.due_date).is_some_and(|d| d <= sd));
                let post_snap_start = if has_agreement_on_sd && has_due_open {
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
                        if lod >= sd {
                            if end_rep.summary.payoff_quote_cents != 0 || extra_overpay != 0 {
                                open_bills_close_ok = false;
                                open_bills_detail = format!(
                                    "Open bills paid as listed leave payoff={}¢ and extra overpayment={}¢ on {}.",
                                    end_rep.summary.payoff_quote_cents,
                                    extra_overpay,
                                    end_d
                                );
                            }
                        } else if term_last_due_opt.is_some_and(|tld| sd <= tld) {
                            // #245 Item 4 (before maturity, all open bills past due): paying them
                            // must leave zero principal and zero extra overpayment (only unpaid dated fees).
                            if extra_overpay != 0
                                || end_rep.summary.remaining_principal_cents != 0
                                || end_rep.summary.payoff_quote_cents > report.summary.unpaid_fees_cents
                            {
                                open_bills_close_ok = false;
                                open_bills_detail = format!(
                                    "Open bills paid as listed leave principal={}¢, payoff={}¢ (fees={}¢) and extra overpayment={}¢ on {}.",
                                    end_rep.summary.remaining_principal_cents,
                                    end_rep.summary.payoff_quote_cents,
                                    report.summary.unpaid_fees_cents,
                                    extra_overpay,
                                    end_d
                                );
                            }
                        } else {
                            // #245 Item 4 (strictly past maturity, all open bills past due):
                            // AMORTIZED allows only #141 post-maturity interest and unpaid dated fees
                            // (never unbilled principal); DSI/MOB allow only unpaid dated fees.
                            let sum_open_bills: i64 = open_bills
                                .iter()
                                .map(|b| b.remaining_due_cents)
                                .fold(0i64, i64::saturating_add);
                            let bad = if end_rep.summary.payoff_quote_cents == 0 && extra_overpay == 0 {
                                // Paying the listed open bills closed the loan cleanly (e.g. negative interest credit, #157).
                                false
                            } else if input.billing_model == BillingModel::Amortized {
                                let prin_sa = report
                                    .summary
                                    .remaining_principal_cents
                                    .saturating_add(report.summary.set_aside_cents);
                                // Positive balance modifications dated strictly after term_last_due increase
                                // AMORTIZED principal after all scheduled bills have closed (setup.rs only
                                // attaches mods with d <= tld to bills).
                                let post_mat_bal_mods: i64 = term_last_due_opt.map_or(0, |tld| {
                                    input
                                        .balance_modifications
                                        .iter()
                                        .filter(|m| {
                                            let known_ok = as_known_ymd.is_none_or(|ak| {
                                                m.entered_date
                                                    .as_deref()
                                                    .filter(|s| !s.trim().is_empty())
                                                    .and_then(Ymd::parse)
                                                    .is_none_or(|ed| ed <= ak)
                                            });
                                            known_ok
                                                && Ymd::parse(&m.effective_date)
                                                    .is_some_and(|d| d > tld && d <= sd)
                                        })
                                        .map(|m| m.amount_cents)
                                        .fold(0i64, i64::saturating_add)
                                        .max(0)
                                });
                                // On IO loans, rebalance_io_bills shifts shrunk IO paid_interest onto later bills'
                                // paid_principal_cents (`amort_io_overpaid_credit_final`) while keeping loan-level
                                // remaining_principal_cents unchanged until payoff/settlement consumes that credit (#119.3/#164).
                                let io_reclass_credit = if input.interest_only_periods > 0
                                    || input.opening.as_ref().is_some_and(|o| {
                                        o.interest_only_periods_left.is_some_and(|n| n > 0)
                                            || o.prepaid_future_periods
                                                .iter()
                                                .any(|p| p.interest_only)
                                    })
                                {
                                    let sum_bill_paid_prin: i64 = report
                                        .bills
                                        .iter()
                                        .map(|b| b.paid_principal_cents)
                                        .fold(0i64, i64::saturating_add);
                                    sum_bill_paid_prin
                                        .saturating_sub(report.summary.total_paid_principal_cents)
                                        .max(0)
                                } else {
                                    0
                                };
                                let allowed_left = (report.summary.payoff_quote_cents - sum_open_bills)
                                    .max(0)
                                    .max(report.summary.unpaid_fees_cents);
                                // Issue #267: Do NOT subtract `fee_credited_on_bills` — open bills on a post-maturity
                                // AMORTIZED loan must still cover full remaining principal + set-aside.
                                extra_overpay != 0
                                    || sum_open_bills
                                        < prin_sa
                                            .saturating_sub(post_mat_bal_mods)
                                            .saturating_sub(io_reclass_credit)
                                            // an interest credit can already cover some of the principal
                                            .min((report.summary.payoff_quote_cents - report.summary.unpaid_fees_cents).max(0))
                                    || end_rep.summary.payoff_quote_cents > allowed_left
                            } else {
                                extra_overpay != 0
                                    || end_rep.summary.payoff_quote_cents > report.summary.unpaid_fees_cents
                            };
                            if bad {
                                open_bills_close_ok = false;
                                open_bills_detail = format!(
                                    "Open bills paid as listed leave payoff={}¢ (fees={}¢, sumOpen={}¢) and extra overpayment={}¢ on {}.",
                                    end_rep.summary.payoff_quote_cents,
                                    report.summary.unpaid_fees_cents,
                                    sum_open_bills,
                                    extra_overpay,
                                    end_d
                                );
                            }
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
        if open_bills_close_ok
            && !report.highlights.is_paid_in_full
            && !is_canceled_now
            && !opening_post_maturity
            && report.summary.payoff_quote_cents > 0
            && report.summary.payoff_quote_cents <= crate::MAX_MONETARY_CENTS
            && report.summary.held_early_payments_cents == 0
            && report.summary.written_off_small_balance_cents == 0
            && waterfall_covers_all
            && input.early_installments != crate::servicing::EarlyInstallmentRule::OnDueDate
            && !report.late_fees.iter().any(|lf| Ymd::parse(&lf.fee_date) == snap_ymd)
        {
            if let Some(sd) = snap_ymd {
                let mut pay_replay = crate::servicing::as_known_on_day(input, sd);
                pay_replay.snapshot_date = sd.to_iso();
                pay_replay.small_balance_cents = 0;
                let synthetic_start = pay_replay.deposits.len();
                pay_replay.deposits.push(crate::servicing::ServicingDeposit {
                    id: "__CERT_PAYOFF_QUOTE_CHECK__".into(),
                    effective_date: sd.to_iso(),
                    amount_cents: report.summary.payoff_quote_cents,
                    active: true,
                    ..Default::default()
                });
                let has_same_day_forgive_modify = pay_replay.changes.iter().any(|c| {
                    matches!(
                        c,
                        ServicingChange::Modify {
                            effective_date,
                            unpaid_interest: crate::servicing::ModifyUnpaidInterestRule::Forgive,
                            ..
                        } if Ymd::parse(effective_date) == Some(sd)
                    )
                });
                let has_same_day_dep_and_term_keep = pay_replay.deposits[..synthetic_start]
                    .iter()
                    .any(|d| {
                        d.active
                            && !d.is_adhoc_refund
                            && Ymd::parse(&d.effective_date) == Some(sd)
                    })
                    && pay_replay.changes.iter().any(|c| {
                        matches!(
                            c,
                            ServicingChange::Term {
                                effective_date,
                                payment: crate::servicing::TermChangePaymentRule::Keep,
                                ..
                            } if Ymd::parse(effective_date) == Some(sd)
                        )
                    });
                let post_snap_start =
                    if has_same_day_forgive_modify || has_same_day_dep_and_term_keep {
                        Some(synthetic_start)
                    } else {
                        None
                    };
                match crate::servicing::evaluate_servicing_loan_post_snapshot_replay(
                    &pay_replay,
                    post_snap_start,
                ) {
                    Ok(after) => {
                        let extra_overpay = after
                            .summary
                            .unallocated_overpayment_cents
                            .saturating_sub(report.summary.unallocated_overpayment_cents);
                        if after.summary.payoff_quote_cents != 0
                            || !after.highlights.is_paid_in_full
                            || (report.summary.unearned_interest_paid_cents == 0
                                && extra_overpay != 0)
                        {
                            open_bills_close_ok = false;
                            open_bills_detail = format!(
                                "Payoff quote ({}¢) on {} does not close the loan cleanly: payoffAfter={}¢, isPaidInFull={}, extraOverpay={}¢.",
                                report.summary.payoff_quote_cents,
                                sd,
                                after.summary.payoff_quote_cents,
                                after.highlights.is_paid_in_full,
                                extra_overpay
                            );
                        }
                    }
                    Err(e) => {
                        open_bills_close_ok = false;
                        open_bills_detail = format!("Payoff quote self-consistency replay error: {}", e);
                    }
                }
            }
        }
        // #338: Verify an open loan past maturity was not supposed to be closed by `smallBalanceCents`.
        if open_bills_close_ok
            && input.small_balance_cents > 0
            && !report.highlights.is_paid_in_full
            && !is_canceled_now
            && report.summary.written_off_small_balance_cents == 0
            && !input.late_fee_rule.as_ref().is_some_and(|r| {
                r.apply_to_loan && report.late_fees.iter().any(|lf| lf.charged_fee_cents > 0)
            })
        {
            if let (Some(sd), Some(tld)) = (snap_ymd, term_last_due_opt) {
                if sd >= tld {
                    let candidates = crate::servicing::small_balance_candidate_dates(input, tld, sd);
                    let (probe_base, _) = crate::servicing::build_small_balance_probe_base(input, sd);
                    let mut triggered_on: Option<(Ymd, i64)> = None;
                    for w_day in candidates {
                        let mut probe = probe_base.clone();
                        probe.snapshot_date = w_day.to_iso();
                        if let Ok(rw) = crate::servicing::evaluate_servicing_loan_with_opts(&probe, true) {
                            if !rw.highlights.is_paid_in_full
                                && rw.summary.payoff_quote_cents > 0
                                && rw.summary.payoff_quote_cents <= input.small_balance_cents
                            {
                                triggered_on = Some((w_day, rw.summary.payoff_quote_cents));
                                break;
                            }
                        }
                    }
                    if let Some((w_day, owed)) = triggered_on {
                        let has_increase_after = input.deposits.iter().any(|d| {
                            d.active
                                && is_known_for_close(&d.entered_date)
                                && ((d.is_adhoc_refund
                                    && Ymd::parse(&d.effective_date).is_some_and(|ed| ed > w_day && ed <= sd))
                                    || d.refunds.iter().any(|r| {
                                        r.mode != crate::servicing::RefundMode::BackdatedReversal
                                            && is_known_for_close(&r.entered_date)
                                            && Ymd::parse(&r.effective_date)
                                                .is_some_and(|rd| rd > w_day && rd <= sd)
                                    }))
                        }) || input.balance_modifications.iter().any(|m| {
                            m.amount_cents > 0
                                && is_known_for_close(&m.entered_date)
                                && Ymd::parse(&m.effective_date).is_some_and(|md| md > w_day && md <= sd)
                        }) || input.fees.iter().any(|f| {
                            f.amount_cents > 0
                                && is_known_for_close(&f.entered_date)
                                && Ymd::parse(&f.effective_date).is_some_and(|fd| fd > w_day && fd <= sd)
                        }) || input.interest_adjustments.iter().any(|a| {
                            a.amount_cents > 0
                                && is_known_for_close(&a.entered_date)
                                && Ymd::parse(&a.effective_date).is_some_and(|ad| ad > w_day && ad <= sd)
                        });
                        if !has_increase_after {
                            open_bills_close_ok = false;
                            open_bills_detail = format!(
                                "Loan owed {}¢ <= smallBalanceCents ({}¢) on {} with no subsequent balance-increasing event, yet remained open.",
                                owed, input.small_balance_cents, w_day
                            );
                        }
                    }
                }
            }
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
        if sched_ok && open_bills_close_ok {
            let (rc_ok, rc_detail) = verify_recalc_day_payment_monotonicity(input, report);
            if !rc_ok {
                open_bills_close_ok = false;
                open_bills_detail = rc_detail;
            }
        }
        if sched_ok && open_bills_close_ok {
            let (ho_ok, ho_detail) =
                verify_handoff_snapshot_equivalence(input, report, opening_post_maturity);
            if !ho_ok {
                open_bills_close_ok = false;
                open_bills_detail = ho_detail;
            }
        }
        if over_prin_on_clean
            || exact_amort_clean_fail
            || !(prin_sum_ok || open_bills_replay_ran)
            || !closing_ok
            || !tila_ok
            || !open_bills_close_ok
        {
            open_bills_replay_ran_outer = open_bills_replay_ran;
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
            open_bills_replay_ran_outer = open_bills_replay_ran;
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
                        Some(o) => o.current_period_clamp_31st.unwrap_or_else(|| {
                            match o.current_period_start.as_deref().and_then(Ymd::parse) {
                                Some(ps) => us30_period_clamps_31st(ps, p1_due, feb),
                                None => feb >= 30,
                            }
                        }),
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
                let whole_by_days_extra = input.billing_model == BillingModel::MonthlyOnBalance
                    && !input.partial_months.period_length_is_by_days()
                    && input.partial_months.extra_principal_is_by_days();
                skip_line_days
                    || report.accrual_lines.iter().all(|l| {
                        if l.convention != DayCountConvention::Thirty360Us {
                            return true;
                        }
                        if let (Some(fd), Some(td)) = (Ymd::parse(&l.from_date), Ymd::parse(&l.to_date)) {
                            if td < fd {
                                return true;
                            }
                            let adr_0007_actual_days = input.billing_model
                                == BillingModel::MonthlyOnBalance
                                && l.note.as_deref()
                                    == Some("Monthly-on-balance partial-month billing (BY_DAYS)")
                                && report.bills.iter().enumerate().any(|(bi, b)| {
                                    let (Some(p_start), Some(p_due)) =
                                        (Ymd::parse(&b.period_start), Ymd::parse(&b.due_date))
                                    else {
                                        return false;
                                    };
                                    if !(p_start <= fd && td <= p_due) {
                                        return false;
                                    }
                                    let bill_freq = if bi == onboarding_n {
                                        input
                                            .opening
                                            .as_ref()
                                            .and_then(|o| o.current_period_payment_frequency)
                                            .unwrap_or(input.payment_frequency)
                                    } else {
                                        input.payment_frequency
                                    };
                                    let bill_anc = p_ancs.get(bi).copied().unwrap_or(sub_a);
                                    let sm_pair = input.due_days.unwrap_or_else(|| {
                                        crate::servicing::PaymentFrequency::default_semi_monthly_pair(
                                            bill_anc,
                                        )
                                    });
                                    let Some((_, _, bill_ppy, force)) =
                                        crate::servicing::mob_whole_period_share_at(
                                            p_start,
                                            p_due,
                                            p_start,
                                            p_due,
                                            bill_freq,
                                            bill_anc,
                                            sm_pair,
                                            false,
                                            false,
                                            whole_by_days_extra,
                                        )
                                    else {
                                        return false;
                                    };
                                    force
                                        || bill_ppy == 0
                                        || 360 % bill_ppy != 0
                                        || def_anc.is_none()
                                        || days_across_anchors(
                                            p_start,
                                            p_due,
                                            DayCountConvention::Thirty360Us,
                                            def_anc,
                                            &sched,
                                        ) != (360 / bill_ppy) as i64
                                });
                            let expected_days = if adr_0007_actual_days {
                                fd.days_between(td)
                            } else {
                                days_across_anchors(
                                    fd,
                                    td,
                                    DayCountConvention::Thirty360Us,
                                    def_anc,
                                    &sched,
                                )
                            };
                            l.days == expected_days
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
        closure_checked: open_bills_replay_ran_outer || report.highlights.is_paid_in_full,
        core_version: format!("twinpencils-core {}", env!("CARGO_PKG_VERSION")),
        invariants,
        engines: vec![
            ProofEngineCapability {
                engine: "Rust Core Runtime Invariant Verifier".into(),
                tier: "TIER_1_RUNTIME_CHECKS".into(),
                status: "ACTIVE".into(),
                target: "WASM + Native ARM64/x86_64".into(),
                notes: "Executes 7 runtime self-consistency checks (accounting conservation, independent payoff/accrual reconciliation, schedule conservation, rounding bounds, and calendar laws) directly on crates/twinpencils-core outputs. Does not certify external contract compliance.".into(),
            },
        ],
    })
}

