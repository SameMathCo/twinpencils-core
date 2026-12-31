use super::*;
use crate::calendar::{encode_us30_anchor, resolve_rate_millionths, us30_period_clamps_31st, DayCountConvention};
use crate::date::Ymd;
use crate::dsi::accrue_across_rates_and_anchors;
use crate::fixed_monthly::try_build_fixed_monthly_schedule;
use crate::servicing::{
    evaluate_servicing_loan, BillingModel, ModifyUnpaidInterestRule, ServicingChange,
    ServicingEvaluationReport, ServicingLoanInput, SkipInterestRule,
};

/// Issue #170: Verify that across `MODIFY` and `FREQUENCY` transition boundaries (`eff` and `firstDueDate`),
/// payoff never falls day-over-day on clean days with no payment, credit, forgiveness, or fee waiver.
pub(super) fn verify_modify_frequency_monotonicity(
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
pub(super) fn verify_forward_cash_refund_conservation(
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
    let as_known_ymd = input
        .as_known_on_date
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .and_then(Ymd::parse);
    let opening_overpay = input
        .opening
        .as_ref()
        .map_or(0, |o| o.unallocated_overpayment_cents.max(0));
    let mut adhoc_sum = 0i64;
    let mut non_adhoc_paid_sum = 0i64;
    for d in &input.deposits {
        if !d.active
            || as_known_ymd.is_some_and(|ak| {
                d.entered_date
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .and_then(Ymd::parse)
                    .is_some_and(|ed| ed > ak)
            })
        {
            continue;
        }
        let Some(deff) = Ymd::parse(&d.effective_date) else {
            continue;
        };
        if deff > snapshot {
            continue;
        }
        let returned = d.returned_date.as_deref().is_some_and(|rs| {
            as_known_ymd.is_none_or(|ak| {
                d.return_entered_date
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .and_then(Ymd::parse)
                    .is_none_or(|ed| ed <= ak)
            }) && Ymd::parse(rs).is_some_and(|rd| rd <= snapshot)
        });
        if returned {
            continue;
        }
        if d.is_adhoc_refund {
            adhoc_sum = adhoc_sum.saturating_add(d.amount_cents.max(0));
        } else {
            let own_rf: i64 = d
                .refunds
                .iter()
                .filter(|r| {
                    Ymd::parse(&r.effective_date).is_some_and(|re| re <= snapshot)
                        && as_known_ymd.is_none_or(|ak| {
                            r.entered_date
                                .as_deref()
                                .filter(|s| !s.trim().is_empty())
                                .and_then(Ymd::parse)
                                .is_none_or(|ed| ed <= ak)
                        })
                })
                .map(|r| r.amount_cents.max(0))
                .fold(0i64, i64::saturating_add);
            non_adhoc_paid_sum =
                non_adhoc_paid_sum.saturating_add((d.amount_cents - own_rf).max(0));
        }
    }
    let unmatched_adhoc_prin = (adhoc_sum - non_adhoc_paid_sum - opening_overpay).max(0);
    let expected_prin = base_prin
        .saturating_add(bal_mod_sum)
        .saturating_add(unmatched_adhoc_prin)
        .saturating_sub(s.total_paid_principal_cents);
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
        && !input.credit_unused_days_on_payoff.is_on()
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
        && !input.credit_unused_days_on_payoff.is_on()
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
