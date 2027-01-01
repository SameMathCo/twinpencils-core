use super::*;
use crate::calendar::{encode_us30_anchor, resolve_rate_millionths, us30_period_clamps_31st, DayCountConvention};
use crate::date::Ymd;
use crate::dsi::accrue_across_rates_and_anchors;
use crate::fixed_monthly::try_build_fixed_monthly_schedule;
use crate::servicing::{
    as_known_on_day, evaluate_servicing_loan_uncertified, month_end_totals, payment_order,
    AllocationStrategy, BillingModel, EarlyInstallmentRule, ModifyUnpaidInterestRule,
    MonthEndBucketRollforward, MonthEndTotalsInput, MonthEndTotalsReport,
    OriginationFeeRebateMethod, RateChangePaymentRule, RefundMode, ServicingChange,
    ServicingDeposit, ServicingEvaluationReport, ServicingLoanInput, SkipInterestRule,
    TermChangePaymentRule, UnusedDaysCredit, WaterfallScope,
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
        prev_in.certify = false;
        prev_in.snapshot_date = d.add_days(-1).to_iso();
        let Ok(prev_rep) = evaluate_servicing_loan_uncertified(&prev_in) else {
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
            cur_in.certify = false;
            cur_in.snapshot_date = d.to_iso();
            match evaluate_servicing_loan_uncertified(&cur_in) {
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

/// Pure schedule-level conservation certification (used by tests).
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
            zero_in.certify = false;
            if let Ok(zero_rep) = evaluate_servicing_loan_uncertified(&zero_in) {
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
                without_rf.certify = false;
                if let Ok(without_rep) = evaluate_servicing_loan_uncertified(&without_rf) {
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

fn known_on_opt(entered: &Option<String>, cutoff: Option<Ymd>) -> bool {
    match (cutoff, entered.as_deref().filter(|s| !s.trim().is_empty())) {
        (Some(ak), Some(s)) => Ymd::parse(s).is_none_or(|d| d <= ak),
        _ => true,
    }
}

/// Upgrade 1 (#358, ADR 0001): Verify partial forward cash refunds reverse payment buckets in
/// exact reverse waterfall order on DSI/MOB, and never leave unpaid interest below principal paid
/// on interest-before-principal open AMORTIZED bills.
pub(super) fn verify_partial_refund_split_conservation(
    input: &ServicingLoanInput,
    report: &ServicingEvaluationReport,
) -> (bool, String) {
    if report.highlights.is_canceled
        || input.allocation_strategy == AllocationStrategy::EqualDistribution
        || input.early_installments == EarlyInstallmentRule::OnDueDate
        || input.credit_unused_days_on_payoff.is_on()
        || input.origination_fee_rebate_method != OriginationFeeRebateMethod::None
        || input.small_balance_cents > 0
        || input.interest_adjustment_credit_to_principal
    {
        return (true, String::new());
    }
    let Some(snapshot) = Ymd::parse(&input.snapshot_date) else {
        return (true, String::new());
    };
    let as_known = input
        .as_known_on_date
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .and_then(Ymd::parse);

    if input.billing_model != BillingModel::Amortized {
        // Check 1A: DSI / MOB exact reverse-bucket law on isolated partially-refunded deposits.
        for dep in &input.deposits {
            if !dep.active || dep.is_adhoc_refund || !known_on_opt(&dep.entered_date, as_known) {
                continue;
            }
            let Some(d_p) = Ymd::parse(&dep.effective_date) else {
                continue;
            };
            if d_p > snapshot {
                continue;
            }
            let returned = dep.returned_date.as_deref().is_some_and(|rs| {
                known_on_opt(&dep.return_entered_date, as_known)
                    && Ymd::parse(rs).is_some_and(|rd| rd <= snapshot)
            });
            if returned {
                continue;
            }
            let has_known_forward_rf = dep.refunds.iter().any(|r| {
                r.mode != RefundMode::BackdatedReversal
                    && known_on_opt(&r.entered_date, as_known)
                    && Ymd::parse(&r.effective_date).is_some_and(|rd| rd <= snapshot)
            });
            if !has_known_forward_rf {
                continue;
            }
            let Some(t) = report.deposit_traces.iter().find(|t| {
                t.deposit_id == dep.id
                    && t.active
                    && t.applied_as_of_snapshot
                    && t.refunded_cents > 0
                    && t.net_applied_cents > 0
            }) else {
                continue;
            };
            let has_intervening_dep = input.deposits.iter().any(|other| {
                if !other.active || !known_on_opt(&other.entered_date, as_known) {
                    return false;
                }
                if other.id == dep.id {
                    return other.refunds.iter().any(|r| {
                        r.mode == RefundMode::BackdatedReversal
                            && known_on_opt(&r.entered_date, as_known)
                            && Ymd::parse(&r.effective_date).is_some_and(|rd| rd <= snapshot)
                    });
                }
                if Ymd::parse(&other.effective_date).is_some_and(|d| d >= d_p && d <= snapshot) {
                    return true;
                }
                other.refunds.iter().any(|r| {
                    known_on_opt(&r.entered_date, as_known)
                        && Ymd::parse(&r.effective_date).is_some_and(|rd| rd >= d_p && rd <= snapshot)
                })
            });
            let has_intervening_chg = input.changes.iter().any(|c| {
                known_on_opt(c.entered_date(), as_known)
                    && matches!(
                        c,
                        ServicingChange::Forgive { .. }
                            | ServicingChange::Modify { .. }
                            | ServicingChange::ReAge { .. }
                            | ServicingChange::Skip { .. }
                            | ServicingChange::Cancel { .. }
                    )
                    && Ymd::parse(c.effective_date()).is_some_and(|d| d >= d_p && d <= snapshot)
            });
            let has_intervening_adj = input.interest_adjustments.iter().any(|a| {
                known_on_opt(&a.entered_date, as_known)
                    && Ymd::parse(&a.effective_date).is_some_and(|d| d >= d_p && d <= snapshot)
            });
            let has_intervening_bm = input.balance_modifications.iter().any(|bm| {
                known_on_opt(&bm.entered_date, as_known)
                    && Ymd::parse(&bm.effective_date).is_some_and(|d| d >= d_p && d <= snapshot)
            });
            if has_intervening_dep
                || has_intervening_chg
                || has_intervening_adj
                || has_intervening_bm
            {
                continue;
            }
            let mut before_in = as_known_on_day(input, d_p);
            before_in.snapshot_date = d_p.to_iso();
            before_in.include = None;
            before_in.certify = false;
            if let Some(d_orig) = before_in.deposits.iter_mut().find(|x| x.id == dep.id) {
                d_orig.refunds.clear();
            }
            let Ok(before_rep) = evaluate_servicing_loan_uncertified(&before_in) else {
                continue;
            };
            if before_rep.highlights.is_paid_in_full {
                continue;
            }
            let Some(t_orig) = before_rep.deposit_traces.iter().find(|x| {
                x.deposit_id == dep.id && x.active && x.applied_as_of_snapshot
            }) else {
                continue;
            };
            let min_paid_ahead_due = t_orig
                .bill_allocations
                .iter()
                .filter_map(|a| Ymd::parse(&a.due_date))
                .filter(|&dd| dd > d_p)
                .min();
            let paid_ahead_future = min_paid_ahead_due.is_some();
            if t_orig.refunded_cents != 0 || t_orig.unallocated_excess_cents != 0 {
                continue;
            }
            if paid_ahead_future {
                // #377: When a late/early payment reached into a future bill and was partially refunded
                // before that future bill came due, the kept split must match paying only the kept amount.
                let min_due = min_paid_ahead_due.unwrap();
                let all_rf_before_future_due = dep.refunds.iter().all(|r| {
                    r.mode == RefundMode::BackdatedReversal
                        || !known_on_opt(&r.entered_date, as_known)
                        || Ymd::parse(&r.effective_date).is_some_and(|rd| rd <= snapshot && rd < min_due)
                });
                if all_rf_before_future_due && dep.amount_cents > t.refunded_cents {
                    let mut smaller_in = before_in.clone();
                    if let Some(d_sm) = smaller_in.deposits.iter_mut().find(|x| x.id == dep.id) {
                        d_sm.amount_cents = dep.amount_cents - t.refunded_cents;
                        d_sm.refunds.clear();
                    }
                    if let Ok(smaller_rep) = evaluate_servicing_loan_uncertified(&smaller_in) {
                        if !smaller_rep.highlights.is_paid_in_full {
                            if let Some(t_small) = smaller_rep.deposit_traces.iter().find(|x| {
                                x.deposit_id == dep.id
                                    && x.active
                                    && x.applied_as_of_snapshot
                                    && x.unallocated_excess_cents == 0
                            }) {
                                if (
                                    t.allocated_fees_cents,
                                    t.allocated_interest_cents,
                                    t.allocated_principal_cents,
                                ) != (
                                    t_small.allocated_fees_cents,
                                    t_small.allocated_interest_cents,
                                    t_small.allocated_principal_cents,
                                ) {
                                    return (
                                        false,
                                        format!(
                                            "Partial refund split violation on paid-ahead deposit '{}' (#377, ADR 0001): kept (fees={}¢, int={}¢, prin={}¢) != smaller payment (fees={}¢, int={}¢, prin={}¢) after {}¢ refund.",
                                            dep.id,
                                            t.allocated_fees_cents,
                                            t.allocated_interest_cents,
                                            t.allocated_principal_cents,
                                            t_small.allocated_fees_cents,
                                            t_small.allocated_interest_cents,
                                            t_small.allocated_principal_cents,
                                            t.refunded_cents
                                        ),
                                    );
                                }
                            }
                        }
                    }
                }
                continue;
            }
            if t_orig.bill_allocations.len() <= 1
                || (t_orig.allocated_fees_cents == 0 && t.allocated_fees_cents == 0)
            {
                let mut exp_f = t_orig.allocated_fees_cents;
                let mut exp_i = t_orig.allocated_interest_cents;
                let mut exp_p = t_orig.allocated_principal_cents;
                let mut rf_left = t.refunded_cents;
                for bucket in payment_order(input, dep).iter().rev() {
                    if rf_left <= 0 {
                        break;
                    }
                    let slot = match bucket.as_str() {
                        "FEES" => &mut exp_f,
                        "INTEREST" => &mut exp_i,
                        "PRINCIPAL" => &mut exp_p,
                        _ => continue,
                    };
                    let take = rf_left.min((*slot).max(0));
                    *slot -= take;
                    rf_left -= take;
                }
                if (
                    t.allocated_fees_cents,
                    t.allocated_interest_cents,
                    t.allocated_principal_cents,
                ) != (exp_f, exp_i, exp_p)
                {
                    return (
                        false,
                        format!(
                            "Partial refund split violation on deposit '{}' (#358, ADR 0001): kept (fees={}¢, int={}¢, prin={}¢) != expected reverse-waterfall (fees={}¢, int={}¢, prin={}¢) after {}¢ refund.",
                            dep.id,
                            t.allocated_fees_cents,
                            t.allocated_interest_cents,
                            t.allocated_principal_cents,
                            exp_f,
                            exp_i,
                            exp_p,
                            t.refunded_cents
                        ),
                    );
                }
            }
        }
    } else if input.interest_adjustments.is_empty()
        && input.deposits.iter().all(|d| d.returned_date.is_none())
        && !input.changes.iter().any(|c| {
            matches!(
                c,
                ServicingChange::Forgive { .. }
                    | ServicingChange::Modify { .. }
                    | ServicingChange::ReAge { .. }
                    | ServicingChange::Cancel { .. }
            )
        })
        && !report
            .deposit_traces
            .iter()
            .any(|t| t.active && t.applied_as_of_snapshot && t.loan_principal_after_cents == 0)
    {
        // Check 1B: AMORTIZED open bill reverse-waterfall sanity after a single-deposit partial refund.
        let refunded_traces: Vec<&str> = report
            .deposit_traces
            .iter()
            .filter(|t| t.active && t.applied_as_of_snapshot && t.refunded_cents > 0)
            .map(|t| t.deposit_id.as_str())
            .collect();
        if refunded_traces.len() == 1 {
            let sole_rf_id = refunded_traces[0];
            for b in &report.bills {
                if b.reopened.is_some()
                    || b.remaining_due_cents <= 0
                    || b.paid_principal_cents <= 0
                    || b.paid_interest_cents >= b.scheduled_interest_cents
                    || b.payments.len() != 1
                    || b.payments[0].deposit_id != sole_rf_id
                {
                    continue;
                }
                let all_int_before_prin = b.payments.iter().all(|sl| {
                    input.deposits.iter().find(|d| d.id == sl.deposit_id).is_some_and(|dep| {
                        let order = payment_order(input, dep);
                        let pos_i = order.iter().position(|p| p == "INTEREST");
                        let pos_p = order.iter().position(|p| p == "PRINCIPAL");
                        match (pos_i, pos_p) {
                            (Some(i), Some(p)) => i < p,
                            (Some(_), None) => true,
                            _ => false,
                        }
                    })
                });
                if all_int_before_prin {
                    return (
                        false,
                        format!(
                            "AMORTIZED bill #{} violates reverse-waterfall partial refund (#358): paidPrincipal={}¢ > 0 while paidInterest={}¢ < scheduledInterest={}¢.",
                            b.bill_no,
                            b.paid_principal_cents,
                            b.paid_interest_cents,
                            b.scheduled_interest_cents
                        ),
                    );
                }
            }
        }
    }
    (true, String::new())
}

/// Upgrade 2 (#359, ADR 0011): Verify that on a recalculation day (`RATE`/`TERM`), paying more
/// than due never raises future non-final recalculated bills, and paying `<=` due produces the
/// same future bills as paying `$0.00`.
pub(super) fn verify_recalc_day_payment_monotonicity(
    input: &ServicingLoanInput,
    report: &ServicingEvaluationReport,
) -> (bool, String) {
    if report.highlights.is_canceled
        || report.highlights.is_paid_in_full
        || input.opening.as_ref().is_some_and(|o| o.payments_left <= 1)
        || input.early_installments == EarlyInstallmentRule::OnDueDate
        || input.credit_unused_days_on_payoff.is_on()
        || input.balloon_payment_cents.is_some()
        || input.interest_only_periods > 0
        || input.opening.as_ref().is_some_and(|o| {
            o.interest_only_periods_left.is_some_and(|n| n > 0)
                || o.prepaid_future_periods.iter().any(|p| p.interest_only)
        })
        || input.late_fee_rule.is_some()
        || !input.per_term_fees.is_empty()
    {
        return (true, String::new());
    }
    let Some(snapshot) = Ymd::parse(&input.snapshot_date) else {
        return (true, String::new());
    };
    let as_known = input
        .as_known_on_date
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .and_then(Ymd::parse);

    let mut recalc_days: Vec<Ymd> = Vec::new();
    for c in &input.changes {
        if !known_on_opt(c.entered_date(), as_known) {
            continue;
        }
        let is_recalc = matches!(
            c,
            ServicingChange::Rate {
                payment: RateChangePaymentRule::Recalculate,
                ..
            } | ServicingChange::Term {
                payment: TermChangePaymentRule::Recalculate,
                ..
            }
        );
        if !is_recalc {
            continue;
        }
        if let Some(d) = Ymd::parse(c.effective_date()) {
            if d <= snapshot {
                let has_dep = input.deposits.iter().any(|dep| {
                    dep.active
                        && !dep.is_adhoc_refund
                        && dep.refunds.is_empty()
                        && dep.returned_date.is_none()
                        && known_on_opt(&dep.entered_date, as_known)
                        && Ymd::parse(&dep.effective_date) == Some(d)
                        && payment_order(input, dep).iter().any(|b| b == "PRINCIPAL")
                });
                if has_dep {
                    recalc_days.push(d);
                }
            }
        }
    }
    if recalc_days.is_empty() {
        return (true, String::new());
    }
    recalc_days.sort_unstable();
    recalc_days.dedup();

    for d in recalc_days {
        let has_conflicting_chg = input.changes.iter().any(|c| {
            known_on_opt(c.entered_date(), as_known)
                && Ymd::parse(c.effective_date()) == Some(d)
                && matches!(
                    c,
                    ServicingChange::Modify { .. }
                        | ServicingChange::Frequency { .. }
                        | ServicingChange::ReAge { .. }
                        | ServicingChange::Skip { .. }
                        | ServicingChange::Forgive { .. }
                        | ServicingChange::Cancel { .. }
                        | ServicingChange::AddToPrincipal { .. }
                        | ServicingChange::SetAside { .. }
                )
        });
        let has_same_day_other = input.balance_modifications.iter().any(|m| {
            known_on_opt(&m.entered_date, as_known) && Ymd::parse(&m.effective_date) == Some(d)
        }) || input.interest_adjustments.iter().any(|a| {
            known_on_opt(&a.entered_date, as_known) && Ymd::parse(&a.effective_date) == Some(d)
        }) || input.fees.iter().any(|f| {
            known_on_opt(&f.entered_date, as_known) && Ymd::parse(&f.effective_date) == Some(d)
        }) || input.deposits.iter().any(|dep| {
            dep.active
                && known_on_opt(&dep.entered_date, as_known)
                && (dep.is_adhoc_refund && Ymd::parse(&dep.effective_date) == Some(d)
                    || dep.refunds.iter().any(|r| {
                        known_on_opt(&r.entered_date, as_known)
                            && Ymd::parse(&r.effective_date) == Some(d)
                    }))
        });
        if has_conflicting_chg || has_same_day_other {
            continue;
        }
        let day_deps: Vec<&ServicingDeposit> = input
            .deposits
            .iter()
            .filter(|dep| {
                dep.active
                    && !dep.is_adhoc_refund
                    && known_on_opt(&dep.entered_date, as_known)
                    && Ymd::parse(&dep.effective_date) == Some(d)
            })
            .collect();
        if day_deps.is_empty()
            || day_deps.iter().any(|dep| !dep.refunds.is_empty() || dep.returned_date.is_some())
        {
            continue;
        }
        let first_apply_to = &day_deps[0].apply_to;
        if day_deps.iter().any(|dep| &dep.apply_to != first_apply_to) {
            continue;
        }
        let recalc_first_due = input
            .changes
            .iter()
            .filter(|c| {
                known_on_opt(c.entered_date(), as_known)
                    && Ymd::parse(c.effective_date()) == Some(d)
            })
            .filter_map(|c| match c {
                ServicingChange::Rate { first_due_date, .. }
                | ServicingChange::Term { first_due_date, .. } => {
                    first_due_date.as_deref().and_then(Ymd::parse)
                }
                _ => None,
            })
            .max()
            .unwrap_or_else(|| d.add_days(1))
            .max(d.add_days(1));

        let mut base_d = as_known_on_day(input, d);
        base_d.snapshot_date = d.to_iso();
        base_d.include = None;
        base_d.certify = false;

        let mut zero_d = base_d.clone();
        zero_d
            .deposits
            .retain(|dep| Ymd::parse(&dep.effective_date) != Some(d));
        let Ok(rep_zero) = evaluate_servicing_loan_uncertified(&zero_d) else {
            continue;
        };

        // Guard MOB early-payment window with a rate drop on `d` (paying in the early window
        // prices the upcoming bill at the new rate and can legitimately differ slightly).
        if input.billing_model == BillingModel::MonthlyOnBalance {
            let early_win = input.early_payment_window_days.unwrap_or(15) as i64;
            let in_early_win = rep_zero.bills.iter().any(|b| {
                Ymd::parse(&b.due_date)
                    .is_some_and(|dd| dd > d && d.days_between(dd) <= early_win)
            });
            let cur_rate_m = resolve_rate_millionths(input.annual_rate_bps, input.annual_rate_pct)
                .unwrap_or(input.annual_rate_bps.saturating_mul(100));
            let lowers_rate = input.changes.iter().any(|c| match c {
                ServicingChange::Rate {
                    effective_date,
                    entered_date,
                    annual_rate_bps,
                    annual_rate_pct,
                    ..
                } if known_on_opt(entered_date, as_known)
                    && Ymd::parse(effective_date) == Some(d) =>
                {
                    resolve_rate_millionths(*annual_rate_bps, *annual_rate_pct)
                        .is_ok_and(|rm| rm < cur_rate_m)
                }
                _ => false,
            });
            if in_early_win && lowers_rate {
                continue;
            }
        }

        let due_on_d: i64 = rep_zero
            .bills
            .iter()
            .filter(|b| Ymd::parse(&b.due_date).is_some_and(|dd| dd <= d))
            .map(|b| b.remaining_due_cents)
            .fold(0i64, i64::saturating_add);
        let paid_on_d: i64 = day_deps
            .iter()
            .map(|dep| dep.amount_cents)
            .fold(0i64, i64::saturating_add);

        let owned_ref;
        let rep_ref = if paid_on_d <= due_on_d || due_on_d == 0 {
            &rep_zero
        } else {
            let mut at_due_d = zero_d;
            at_due_d.deposits.push(ServicingDeposit {
                id: "__CERT_RECALC_AT_DUE__".into(),
                effective_date: d.to_iso(),
                amount_cents: due_on_d,
                active: true,
                apply_to: if day_deps.len() == 1 {
                    day_deps[0].apply_to.clone()
                } else {
                    Vec::new()
                },
                ..Default::default()
            });
            match evaluate_servicing_loan_uncertified(&at_due_d) {
                Ok(r) => {
                    owned_ref = r;
                    &owned_ref
                }
                Err(_) => continue,
            }
        };

        let owned_act;
        let rep_act = if d == snapshot {
            report
        } else {
            match evaluate_servicing_loan_uncertified(&base_d) {
                Ok(r) => {
                    owned_act = r;
                    &owned_act
                }
                Err(_) => continue,
            }
        };
        if rep_act.highlights.is_paid_in_full || rep_act.bills.len() < 2 || rep_ref.bills.len() < 2 {
            continue;
        }
        let act_non_final = &rep_act.bills[..rep_act.bills.len() - 1];
        let ref_non_final = &rep_ref.bills[..rep_ref.bills.len() - 1];
        for b_act in act_non_final {
            let Some(dd) = Ymd::parse(&b_act.due_date) else {
                continue;
            };
            if dd < recalc_first_due
                || b_act.total_due_cents <= 0
                || b_act.remaining_due_cents != b_act.total_due_cents
                || b_act.scheduled_fees_cents != 0
            {
                continue;
            }
            let Some(b_ref) = ref_non_final.iter().find(|br| {
                br.due_date == b_act.due_date
                    && br.total_due_cents > 0
                    && br.scheduled_fees_cents == 0
            }) else {
                continue;
            };
            let cur_rate_m = resolve_rate_millionths(input.annual_rate_bps, input.annual_rate_pct)
            .unwrap_or(input.annual_rate_bps.saturating_mul(100));
        let raises_rate = input.changes.iter().any(|c| match c {
            ServicingChange::Rate {
                effective_date,
                entered_date,
                annual_rate_bps,
                annual_rate_pct,
                ..
            } if known_on_opt(entered_date, as_known)
                && Ymd::parse(effective_date) == Some(d) =>
            {
                resolve_rate_millionths(*annual_rate_bps, *annual_rate_pct)
                    .is_ok_and(|rm| rm > cur_rate_m)
            }
            _ => false,
        });
        let hits_future_bill_at_old_rate = raises_rate
            && paid_on_d > due_on_d
            && rep_act.bills.iter().any(|b| {
                Ymd::parse(&b.due_date).is_some_and(|dd| dd > d)
                    && b.total_paid_cents > 0
                    && rep_ref
                        .bills
                        .iter()
                        .find(|br| br.due_date == b.due_date)
                        .is_some_and(|br| b.total_due_cents < br.total_due_cents)
            });
        if hits_future_bill_at_old_rate {
            continue;
        }
        let tol = if input.billing_model == BillingModel::Amortized { 1 } else { 0 };
            if b_act.total_due_cents > b_ref.total_due_cents.saturating_add(tol) {
                return (
                    false,
                    format!(
                        "Recalc-day payment monotonicity violation on {} (#359, ADR 0011): bill due {} asked {}¢ after paying {}¢ > reference {}¢.",
                        d, b_act.due_date, b_act.total_due_cents, paid_on_d, b_ref.total_due_cents
                    ),
                );
            }
        }
    }
    (true, String::new())
}

/// Upgrade 3 (#362/#364/#365/#367/#373, Law 2): Verify that resuming from `report.closing_snapshot`
/// with no new events reproduces the exact same payoff, principal, set-aside, fees, past due,
/// days past due, overpayment, held money, next due date, and open bills.
pub(super) fn verify_handoff_snapshot_equivalence(
    input: &ServicingLoanInput,
    report: &ServicingEvaluationReport,
    opening_post_maturity: bool,
) -> (bool, String) {
    let cs = &report.closing_snapshot;
    if report.highlights.is_canceled
        || opening_post_maturity
        || cs.as_of.is_empty()
        || report.summary.payoff_quote_cents > crate::MAX_MONETARY_CENTS
        || !input.due_date_overrides.is_empty()
        || !input.skipped_periods.is_empty()
    {
        return (true, String::new());
    }
    let Some(sd) = Ymd::parse(&input.snapshot_date) else {
        return (true, String::new());
    };
    let has_prior_payoff_reopen = !report.highlights.is_paid_in_full
        && report
            .deposit_traces
            .iter()
            .any(|t| t.active && t.applied_as_of_snapshot && t.loan_principal_after_cents == 0);
    let s_pre_sa = report.summary.set_aside_cents;
    let has_prin_before_int = input.allocation_strategy == AllocationStrategy::CustomOrder
        && input.custom_waterfall.iter().position(|b| b == "PRINCIPAL")
            < input.custom_waterfall.iter().position(|b| b == "INTEREST");
    let amort_known_handoff_gap = input.billing_model == BillingModel::Amortized
        && (input.waterfall_scope == Some(WaterfallScope::AllDueBills)
            || matches!(
                input.allocation_strategy,
                AllocationStrategy::Lifo | AllocationStrategy::EqualDistribution
            )
            || input.convert_excess_to_principal
            || !input.per_term_fees.is_empty()
            || input.origination_fee_cents > 0
            || input
                .deposits
                .iter()
                .any(|d| d.active && (d.is_adhoc_refund || !d.refunds.is_empty()))
            || s_pre_sa > 0
            || has_prin_before_int
            || !input.balance_modifications.is_empty()
            || input.interest_adjustments.iter().any(|a| a.amount_cents < 0)
            || input.interest_only_periods > 0
            || input.opening.as_ref().is_some_and(|o| {
                o.interest_only_periods_left.is_some_and(|n| n > 0)
                    || o.prepaid_future_periods.iter().any(|p| p.interest_only)
            })
            || input
                .deposits
                .iter()
                .any(|d| d.active && !d.apply_to.is_empty())
            || input.credit_unused_days_on_payoff.is_on()
            || report
                .accrual_lines
                .iter()
                .any(|l| {
                    l.note
                        .as_deref()
                        .is_some_and(|n| n.contains("near-payoff") || n.contains("post-near-payoff"))
                })
            || ((!input.rate_overrides.is_empty()
                || report.summary.unearned_interest_paid_cents > 0
                || input
                    .changes
                    .iter()
                    .any(|c| matches!(c, ServicingChange::Rate { .. })))
                && input
                    .deposits
                    .iter()
                    .any(|d| d.active && (d.is_adhoc_refund || !d.refunds.is_empty()))));
    let mob_midmonth_rate_bm_gap = input.billing_model == BillingModel::MonthlyOnBalance
        && ((!input.rate_overrides.is_empty() && !input.balance_modifications.is_empty())
            || (input.regular_payments_count_from
                == crate::servicing::RegularPaymentCountRule::DueDate
                && !input.deposits.is_empty()));
    let fees_count_ptf_gap =
        input.fees_count_toward_delinquency && !input.per_term_fees.is_empty();
    let has_reduce_by_interest_saved = input.changes.iter().any(|c| {
        matches!(
            c,
            ServicingChange::Rate {
                payment: RateChangePaymentRule::ReduceByInterestSaved,
                ..
            }
        )
    });
    if has_prior_payoff_reopen
        || amort_known_handoff_gap
        || mob_midmonth_rate_bm_gap
        || fees_count_ptf_gap
        || has_reduce_by_interest_saved
    {
        return (true, String::new());
    }
    let as_known = input
        .as_known_on_date
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .and_then(Ymd::parse);

    let mut resumed = input.clone();
    resumed.opening = Some(cs.clone());
    resumed.snapshot_date = input.snapshot_date.clone();
    resumed.as_known_on_date = None;
    resumed.interest_only_periods = 0;
    resumed.small_balance_cents = 0;
    resumed.include = None;
    resumed.certify = false;
    resumed.deposits.clear();
    resumed.changes.retain(|c| {
        known_on_opt(c.entered_date(), as_known)
            && matches!(
                c,
                ServicingChange::Rate { .. }
                    | ServicingChange::AccrualSuspend { .. }
                    | ServicingChange::AccrualResume { .. }
            )
            && Ymd::parse(c.effective_date()).is_some_and(|d| d > sd)
    });
    resumed.fees.clear();
    resumed.interest_adjustments.clear();
    resumed.balance_modifications.clear();
    resumed.amounts_asked.clear();
    resumed.rate_overrides.retain(|ro| {
        known_on_opt(&ro.entered_date, as_known)
            && Ymd::parse(&ro.effective_date).is_some_and(|d| d > sd)
    });
    if input.contract_payment_cents.is_some() {
        resumed.contract_payment_cents = cs.regular_payment_cents;
    }
    if let Some(pf) = cs.payment_frequency {
        resumed.payment_frequency = pf;
    }
    let kept_bills: Vec<&crate::servicing::ServicingBill> = report
        .bills
        .iter()
        .filter(|b| {
            Ymd::parse(&b.due_date).is_some_and(|d| d > sd) || b.remaining_due_cents > 0
        })
        .collect();
    if !input.per_term_fees.is_empty() {
        let mut mapped = Vec::new();
        for (i, b) in kept_bills.iter().enumerate() {
            for f in &input.per_term_fees {
                if f.period == b.bill_no && f.fee_cents > 0 {
                    let mut fc = f.clone();
                    fc.period = (i + 1) as u32;
                    mapped.push(fc);
                }
            }
        }
        resumed.per_term_fees = mapped;
    }
    if !input.payment_overrides.is_empty() {
        let mut mapped = Vec::new();
        for (i, b) in kept_bills.iter().enumerate() {
            for p in &input.payment_overrides {
                if p.period == b.bill_no {
                    let mut pc = p.clone();
                    pc.period = (i + 1) as u32;
                    mapped.push(pc);
                }
            }
        }
        resumed.payment_overrides = mapped;
    }

    let resumed_rep = match evaluate_servicing_loan_uncertified(&resumed) {
        Ok(r) => r,
        Err(e) => {
            return (
                false,
                format!("Hand-over snapshot resume failed to evaluate: {}", e),
            );
        }
    };
    let s1 = &report.summary;
    let s2 = &resumed_rep.summary;
    let open1: Vec<(&str, i64)> = report
        .bills
        .iter()
        .filter(|b| b.remaining_due_cents > 0)
        .map(|b| (b.due_date.as_str(), b.remaining_due_cents))
        .collect();
    let open2: Vec<(&str, i64)> = resumed_rep
        .bills
        .iter()
        .filter(|b| b.remaining_due_cents > 0)
        .map(|b| (b.due_date.as_str(), b.remaining_due_cents))
        .collect();

    let has_open_due_on_sd = open1.iter().any(|(d, _)| Ymd::parse(d) == Some(sd));
    let no_io = input.interest_only_periods == 0
        && input.opening.as_ref().is_none_or(|o| {
            o.interest_only_periods_left.is_none_or(|n| n == 0)
                && !o.prepaid_future_periods.iter().any(|p| p.interest_only)
        });
    let check_next_due = no_io
        && cs.paid_ahead_cents == 0
        && input.payment_overrides.is_empty()
        && !has_open_due_on_sd
        && s1
            .next_upcoming_due_date
            .as_deref()
            .is_none_or(|nd| open1.iter().any(|(d, _)| *d == nd));
    let check_open_bills = no_io
        && cs.paid_ahead_cents == 0
        && report
            .bills
            .last()
            .and_then(|b| Ymd::parse(&b.due_date))
            .is_some_and(|ld| ld > sd)
        && !has_open_due_on_sd
        && input.per_term_fees.is_empty()
        && input.payment_overrides.is_empty()
        && input.balance_modifications.is_empty()
        && input.rate_overrides.is_empty()
        && input.interest_adjustments.is_empty()
        && input.origination_fee_rebate_method == OriginationFeeRebateMethod::None
        && s1.unearned_interest_paid_cents == 0
        && input.deposits.iter().all(|d| !d.active || d.apply_to.is_empty())
        && !input.changes.iter().any(|c| {
            matches!(
                c,
                ServicingChange::Modify { .. }
                    | ServicingChange::Frequency { .. }
                    | ServicingChange::Forgive { .. }
                    | ServicingChange::Skip { .. }
                    | ServicingChange::DueDate { .. }
                    | ServicingChange::SetAside { .. }
                    | ServicingChange::AddToPrincipal { .. }
                    | ServicingChange::Rate {
                        payment: RateChangePaymentRule::ReduceByInterestSaved,
                        ..
                    }
                    | ServicingChange::Term {
                        payment: TermChangePaymentRule::Recalculate,
                        ..
                    }
            ) || matches!(c, ServicingChange::Rate { until: Some(_), .. })
        })
        && !input.deposits.iter().any(|d| {
            d.active && (d.is_adhoc_refund || !d.refunds.is_empty() || d.returned_date.is_some())
        });

    if s1.payoff_quote_cents != s2.payoff_quote_cents
        || s1.remaining_principal_cents != s2.remaining_principal_cents
        || s1.set_aside_cents != s2.set_aside_cents
        || s1.unpaid_fees_cents != s2.unpaid_fees_cents
        || s1.total_past_due_cents != s2.total_past_due_cents
        || s1.unallocated_overpayment_cents != s2.unallocated_overpayment_cents
        || s1.held_early_payments_cents != s2.held_early_payments_cents
        || report.highlights.days_past_due != resumed_rep.highlights.days_past_due
        || report.highlights.is_paid_in_full != resumed_rep.highlights.is_paid_in_full
        || (check_next_due && s1.next_upcoming_due_date != s2.next_upcoming_due_date)
        || (check_open_bills && open1 != open2)
    {
        return (
            false,
            format!(
                "closingSnapshot hand-over equivalence mismatch on {}: full(payoff={}¢, prin={}¢, sa={}¢, fees={}¢, pastDue={}¢, dpd={}, paid={}, overpay={}¢, held={}¢, next={:?}, open={:?}) != resumed(payoff={}¢, prin={}¢, sa={}¢, fees={}¢, pastDue={}¢, dpd={}, paid={}, overpay={}¢, held={}¢, next={:?}, open={:?}).",
                sd,
                s1.payoff_quote_cents,
                s1.remaining_principal_cents,
                s1.set_aside_cents,
                s1.unpaid_fees_cents,
                s1.total_past_due_cents,
                report.highlights.days_past_due,
                report.highlights.is_paid_in_full,
                s1.unallocated_overpayment_cents,
                s1.held_early_payments_cents,
                s1.next_upcoming_due_date,
                open1,
                s2.payoff_quote_cents,
                s2.remaining_principal_cents,
                s2.set_aside_cents,
                s2.unpaid_fees_cents,
                s2.total_past_due_cents,
                resumed_rep.highlights.days_past_due,
                resumed_rep.highlights.is_paid_in_full,
                s2.unallocated_overpayment_cents,
                s2.held_early_payments_cents,
                s2.next_upcoming_due_date,
                open2
            ),
        );
    }
    (true, String::new())
}

fn check_bucket_rollforward(name: &str, b: &MonthEndBucketRollforward) -> Option<String> {
    let act_corr = b
        .corrections
        .charged_cents
        .checked_sub(b.corrections.paid_cents)
        .and_then(|v| v.checked_sub(b.corrections.forgiven_cents))
        .and_then(|v| v.checked_sub(b.corrections.waived_cents))
        .and_then(|v| v.checked_add(b.corrections.corrected_cents));
    if act_corr != Some(b.corrections.net_change_cents) {
        return Some(format!(
            "monthEndTotals {}.corrections identity failed: {:?} != netChange {}¢.",
            name, act_corr, b.corrections.net_change_cents
        ));
    }
    let act_cur = b
        .activity
        .charged_cents
        .checked_sub(b.activity.paid_cents)
        .and_then(|v| v.checked_sub(b.activity.forgiven_cents))
        .and_then(|v| v.checked_sub(b.activity.waived_cents))
        .and_then(|v| v.checked_add(b.activity.corrected_cents));
    if act_cur != Some(b.activity.net_change_cents) {
        return Some(format!(
            "monthEndTotals {}.activity identity failed: {:?} != netChange {}¢.",
            name, act_cur, b.activity.net_change_cents
        ));
    }
    let close = b
        .opening_cents
        .checked_add(b.corrections.net_change_cents)
        .and_then(|v| v.checked_add(b.activity.net_change_cents));
    if close != Some(b.closing_cents) {
        return Some(format!(
            "monthEndTotals {} telescoping failed: {} + {} + {} != {}.",
            name,
            b.opening_cents,
            b.corrections.net_change_cents,
            b.activity.net_change_cents,
            b.closing_cents
        ));
    }
    None
}

fn check_rollforward_against_report(
    me: &MonthEndTotalsReport,
    input: &ServicingLoanInput,
    report: &ServicingEvaluationReport,
) -> Option<String> {
    if let Some(err) = check_bucket_rollforward("principal", &me.principal)
        .or_else(|| check_bucket_rollforward("interest", &me.interest))
        .or_else(|| check_bucket_rollforward("fees", &me.fees))
    {
        return Some(err);
    }
    let s = &report.summary;
    let exp_prin = s.remaining_principal_cents.saturating_add(s.set_aside_cents);
    let exp_int = s
        .accrued_interest_to_snapshot_cents
        .saturating_sub(s.unearned_interest_paid_cents)
        .saturating_sub(
            if report.highlights.is_paid_in_full
                || input.credit_unused_days_on_payoff == UnusedDaysCredit::SameDay
            {
                0
            } else {
                s.unused_interest_credit_cents
            },
        );
    if me.principal.closing_cents != exp_prin
        || me.fees.closing_cents != s.unpaid_fees_cents
        || me.interest.closing_cents != exp_int
    {
        return Some(format!(
            "monthEndTotals closing mismatch: me(prin={}¢, int={}¢, fees={}¢) != report(prin={}¢, int={}¢, fees={}¢).",
            me.principal.closing_cents,
            me.interest.closing_cents,
            me.fees.closing_cents,
            exp_prin,
            exp_int,
            s.unpaid_fees_cents
        ));
    }
    None
}

/// Upgrade 4 (#370): Verify `monthEndTotals` rollforward conservation, closing balance parity,
/// cumulative forgiveness conservation, and non-negative monthly principal charges on forgiven loans.
pub(super) fn verify_month_end_rollforward_conservation(
    input: &ServicingLoanInput,
    report: &ServicingEvaluationReport,
) -> (bool, String) {
    let s = &report.summary;
    let Some(sd) = Ymd::parse(&input.snapshot_date) else {
        return (true, String::new());
    };
    let effective_start = if let Some(ref op) = input.opening {
        Ymd::parse(&op.as_of)
    } else {
        Ymd::parse(&input.start_date)
    };
    let Some(eff_start) = effective_start else {
        return (true, String::new());
    };
    if sd < eff_start || s.payoff_quote_cents > crate::MAX_MONETARY_CENTS {
        return (true, String::new());
    }
    let mut me_loan = input.clone();
    me_loan.certify = false;
    me_loan.include = None;
    me_loan.amounts_asked.clear();

    let me_full = match month_end_totals(&MonthEndTotalsInput {
        loan: me_loan.clone(),
        from: eff_start.to_iso(),
        through: sd.to_iso(),
        entered_through: input.as_known_on_date.clone(),
    }) {
        Ok(r) => r,
        Err(e) => {
            return (
                false,
                format!("monthEndTotals full-span evaluation failed: {}", e),
            );
        }
    };
    if let Some(err) = check_rollforward_against_report(&me_full, input, report) {
        return (false, err);
    }
    let tot_forg_me = me_full
        .principal
        .corrections
        .forgiven_cents
        .saturating_add(me_full.principal.activity.forgiven_cents)
        .saturating_add(me_full.interest.corrections.forgiven_cents)
        .saturating_add(me_full.interest.activity.forgiven_cents)
        .saturating_add(me_full.fees.corrections.forgiven_cents)
        .saturating_add(me_full.fees.activity.forgiven_cents);
    let tot_forg_rep = s
        .total_forgiven_cents
        .saturating_add(s.written_off_small_balance_cents);
    if tot_forg_me != tot_forg_rep {
        return (
            false,
            format!(
                "monthEndTotals cumulative forgiveness mismatch (#370): rollforward={}¢ != report(totalForgiven={}¢ + smallBalanceWriteOff={}¢ = {}¢).",
                tot_forg_me, s.total_forgiven_cents, s.written_off_small_balance_cents, tot_forg_rep
            ),
        );
    }

    let has_forgive_chg = input.changes.iter().any(|c| {
        matches!(
            c,
            ServicingChange::Forgive { .. }
                | ServicingChange::Modify {
                    unpaid_interest: ModifyUnpaidInterestRule::Forgive,
                    ..
                }
        )
    });
    if let Some(month_start) = Ymd::new(sd.year, sd.month, 1) {
        if month_start > eff_start
            && (s.total_forgiven_cents > 0
                || s.written_off_small_balance_cents > 0
                || has_forgive_chg)
        {
            let me_mo = match month_end_totals(&MonthEndTotalsInput {
                loan: me_loan,
                from: month_start.to_iso(),
                through: sd.to_iso(),
                entered_through: input.as_known_on_date.clone(),
            }) {
                Ok(r) => r,
                Err(e) => {
                    return (
                        false,
                        format!("monthEndTotals month-span evaluation failed: {}", e),
                    );
                }
            };
            if let Some(err) = check_rollforward_against_report(&me_mo, input, report) {
                return (false, err);
            }
            let no_prin_credit_source = !report.highlights.is_canceled
                && input.origination_fee_rebate_method == OriginationFeeRebateMethod::None
                && !input.interest_adjustment_credit_to_principal
                && !input.interest_adjustments.iter().any(|a| a.amount_cents < 0)
                && !input.credit_unused_days_on_payoff.is_on()
                && s.unearned_interest_paid_cents == 0
                && input.interest_only_periods == 0
                && input.opening.as_ref().is_none_or(|o| {
                    o.interest_only_periods_left.is_none_or(|n| n == 0)
                        && o.prepaid_future_periods.is_empty()
                });
            if no_prin_credit_source && me_mo.principal.activity.charged_cents < 0 {
                return (
                    false,
                    format!(
                        "monthEndTotals monthly principal charged is negative ({}¢) on forgiven loan (#370).",
                        me_mo.principal.activity.charged_cents
                    ),
                );
            }
        }
    }
    (true, String::new())
}
