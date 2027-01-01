use super::conservation::verify_forward_cash_refund_conservation;
use super::*;
use crate::calendar::{encode_us30_anchor, resolve_rate_millionths, us30_period_clamps_31st, DayCountConvention};
use crate::date::Ymd;
use crate::dsi::{
    accrue_across_rates_and_anchors, accrue_across_rates_and_anchors_with_carry,
    accrue_within_billing_period, replay_dsi_loan, DsiExactCarry, DsiInput,
    DsiInterestRoundingRule, DsiRateSegment, DsiReceipt, WithinBillingPeriodAccrual,
};
use crate::rounding::round_rational;
use crate::servicing::{
    build_effective_rate_timeline, AllocationStrategy, BillingModel, EarlyInstallmentRule,
    PartialMonthMode, ServicingChange, ServicingEvaluationReport, ServicingLoanInput,
    SkipInterestRule,
};
use crate::{checked_add_i64, MAX_MONETARY_CENTS};

/// The open bill of the loan as if the rate stayed as it is. `None` if no rate changes before that bill is due (#371).
fn open_bill_without_later_rates(
    input: &ServicingLoanInput,
    snapshot: Ymd,
    due: Ymd,
    idx: usize,
) -> Option<crate::servicing::ServicingBill> {
    let later = |d: &str| Ymd::parse(d).is_some_and(|d| d > snapshot && d < due);
    let known_on = input.as_known_on_date.as_deref().and_then(Ymd::parse);
    let is_known = |ed: &Option<String>| match (known_on, ed.as_deref().filter(|s| !s.trim().is_empty())) {
        (Some(c), Some(s)) => Ymd::parse(s).is_none_or(|d| d <= c),
        _ => true,
    };
    let mut today = input.clone();
    let mut cut = false;
    today.rate_overrides.retain(|r| !(is_known(&r.entered_date) && later(&r.effective_date)));
    today.changes.retain(|c| {
        !matches!(
            c,
            ServicingChange::Rate { effective_date, entered_date, .. }
                if is_known(entered_date) && later(effective_date)
        )
    });
    for c in &mut today.changes {
        if let ServicingChange::Rate { until, entered_date, .. } = c {
            if is_known(entered_date) && until.as_deref().is_some_and(later) {
                *until = None;
                cut = true;
            }
        }
    }
    if !cut && today.rate_overrides.len() == input.rate_overrides.len() && today.changes.len() == input.changes.len() {
        return None;
    }
    today.certify = false;
    crate::servicing::evaluate_servicing_loan_uncertified(&today).ok()?.bills.into_iter().nth(idx)
}

/// Was bill `idx` the last one on its due date? `later` are the agreements made after that day that the next bill carries:
/// they added it, or they only changed what it asks (#375).
fn was_last_bill(input: &ServicingLoanInput, due: Ymd, idx: usize, later: &[String]) -> bool {
    let mut then = input.clone();
    then.snapshot_date = due.to_iso();
    then.include = None;
    then.certify = false;
    then.amounts_asked.clear();
    then.changes.retain(|c| !later.iter().any(|id| id == c.id()));
    crate::servicing::evaluate_servicing_loan_uncertified(&then).is_ok_and(|r| r.bills.len() <= idx + 1)
}

pub(super) fn verify_payoff_invariant(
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
    // #369: Also verify unpaid fees after small-balance write-off (only canceled loans skip fee check).
    if !is_canceled {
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
        let due_ys = || report.bills.iter().filter_map(|b| Ymd::parse(&b.due_date));
        if !report.highlights.is_paid_in_full {
            let Ok(exp_reb_raw) = crate::servicing::calc_origination_fee_rebate(input, start, due_ys(), snapshot) else {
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
            let Ok(max_reb) = crate::servicing::calc_origination_fee_rebate(input, start, due_ys(), po_d) else {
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
            Some(o) => o.current_period_clamp_31st.unwrap_or_else(|| {
                match o.current_period_start.as_deref().and_then(Ymd::parse) {
                    Some(ps) => us30_period_clamps_31st(ps, p1_due_fp, feb),
                    None => feb >= 30,
                }
            }),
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
                && snapshot >= start
                && !input.deposits.iter().any(|d| Ymd::parse(&d.effective_date).is_some_and(|dt| dt < start));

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
                let trace_overpayment = match sum_active_trace_overpayment(report, "Overflow summing DSI trace unallocated excess.") {
                    Ok(v) => v,
                    Err(e) => return (false, e),
                };
                let opening_overpay = input
                    .opening
                    .as_ref()
                    .map_or(0, |o| o.unallocated_overpayment_cents.max(0));
                let expected_overpay = trace_overpayment.checked_add(opening_overpay);
                if prin != s.remaining_principal_cents
                    || eff_unpaid_int != s.accrued_interest_to_snapshot_cents
                    || dsi_unused_credit_total != s.unused_interest_credit_cents
                    || expected_payoff != Some(s.payoff_quote_cents)
                    || expected_overpay != Some(s.unallocated_overpayment_cents)
                    || report.highlights.overpayment_cents != s.unallocated_overpayment_cents
                {
                    return (
                        false,
                        format!(
                            "DSI ledger mismatch: expected(prin={}, unpaidInt={}, credit={}, payoff={:?}, overpay={:?}) != summary(prin={}, unpaidInt={}, credit={}, payoff={}, overpay={}).",
                            prin,
                            eff_unpaid_int,
                            dsi_unused_credit_total,
                            expected_payoff,
                            expected_overpay,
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
                let opening_mob_deltas: Vec<(Ymd, i64)> = input
                    .opening
                    .as_ref()
                    .and_then(|op| {
                        if op.current_period_split_deltas.is_empty() {
                            return None;
                        }
                        if rate_timeline.has_suspension_in(opening_mob_anchor, schedule_start)
                            || rate_overrides_m
                                .iter()
                                .any(|&(rd, _)| rd > opening_mob_anchor && rd <= schedule_start)
                        {
                            return None;
                        }
                        let mut out = Vec::with_capacity(op.current_period_split_deltas.len());
                        for item in &op.current_period_split_deltas {
                            let d = Ymd::parse(&item.date)?;
                            if d > opening_mob_anchor && d <= schedule_start && item.delta_cents != 0 {
                                out.push((d, item.delta_cents));
                            }
                        }
                        (!out.is_empty()).then_some(out)
                    })
                    .unwrap_or_default();
                let opening_mob_split: Option<(Ymd, i64, Option<i64>)> = if !opening_mob_deltas.is_empty() {
                    None
                } else {
                    input.opening.as_ref().and_then(|op| {
                        let sd_str = op.current_period_split_date.as_deref()?;
                        let sd = Ymd::parse(sd_str)?;
                        let pre = op.current_period_pre_split_interest_cents?;
                        if sd >= opening_mob_anchor && sd <= schedule_start {
                            Some((sd, pre, op.current_period_pre_split_whole_share_interest_cents))
                        } else {
                            None
                        }
                    })
                };
                let mut next_bi = onboarding_unpaid_count;
                let bill_due_dates = &bill_due_dates_all;
                // Reconstruct due dates known on any earlier day by undoing later DUE_DATE moves (#313 Point 5).
                let due_dates_known_on = |day: Ymd| -> Vec<Ymd> {
                    let mut dates = bill_due_dates.clone();
                    for &(eff_d, _, ch) in parsed_changes.iter().rev() {
                        if eff_d <= day || eff_d > snapshot {
                            continue;
                        }
                        if let ServicingChange::DueDate {
                            due_date,
                            new_due_date,
                            ..
                        } = ch
                        {
                            if let (Some(td), Some(nd)) = (Ymd::parse(due_date), Ymd::parse(new_due_date)) {
                                if td >= eff_d {
                                    if let Some(pos) = dates.iter().position(|&d| d == nd) {
                                        let prev_anc = if pos > 0 {
                                            dates[pos - 1].day
                                        } else {
                                            td.day
                                        };
                                        dates[pos] = td;
                                        let sm_p = crate::servicing::PaymentFrequency::default_semi_monthly_pair(prev_anc);
                                        for k in (pos + 1)..dates.len() {
                                            let step = (k - pos) as u32;
                                            let pf = input.payment_frequency;
                                            dates[k] = if pf == crate::servicing::PaymentFrequency::Monthly {
                                                td.add_months(step as i32, Some(prev_anc))
                                            } else if pf == crate::servicing::PaymentFrequency::SemiMonthly {
                                                crate::servicing::PaymentFrequency::next_semi_monthly_on_pair(
                                                    dates[k - 1],
                                                    sm_p,
                                                    false,
                                                )
                                            } else {
                                                pf.due_date_for_period(td, step)
                                            };
                                        }
                                    }
                                }
                            }
                        }
                    }
                    dates
                };
                let init_known_due_dates = due_dates_known_on(schedule_start);
                let mut mob_re_age_dates: Vec<Ymd> = Vec::new();
                for &(eff_d, _, ch) in &parsed_changes {
                    if eff_d <= snapshot && matches!(ch, ServicingChange::ReAge { .. }) {
                        mob_re_age_dates.push(eff_d);
                    }
                }
                mob_re_age_dates.sort();
                mob_re_age_dates.dedup();
                let mut mob_re_age_idx = 0usize;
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
                let mut mod_hist: Vec<(Ymd, i64, bool)> = opening_mob_deltas
                    .iter()
                    .map(|&(d, a)| (d, a, true))
                    .collect();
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
                // The first bill `RE_AGE` adds after the last due date can cover several months (#285).
                for &(eff_d, _, ch) in parsed_changes.iter().filter(|&&(d, _, _)| d <= snapshot) {
                    if let ServicingChange::ReAge { id, .. } = ch {
                        if let Some(bi) = bill_due_dates.iter().position(|&dd| dd > eff_d).filter(|&bi| bi > 0) {
                            let added = report.bills.get(bi).is_some_and(|b| b.change_ids.contains(id));
                            let anc = period_anchors.get(bi).copied().unwrap_or(anchor_day);
                            let pair = bill_sm_pairs.get(bi).copied().unwrap_or(sm_first);
                            // Days that a payment after the old last due date was charged for are not charged again.
                            let charged_since = report.deposit_traces.iter().any(|t| {
                                t.allocated_interest_cents + t.allocated_principal_cents > 0
                                    && Ymd::parse(&t.effective_date).is_some_and(|d| d > bill_due_dates[bi - 1] && d <= eff_d)
                            });
                            if added
                                && (charged_since
                                    || !bill_freqs[bi].is_whole_period(bill_due_dates[bi - 1], bill_due_dates[bi], anc, pair))
                            {
                                freq_forced_by_days.insert(bi);
                            }
                        }
                    }
                }
                // #192: Days inside a waived month cost nothing; days before and after are charged as usual.
                let in_waived_month = |from: Ymd, to: Ymd| waived_months.iter().any(|&(a, b)| a < to && b > from);
                let wps_for_bi = |from_d: Ymd, to_d: Ymd, bi: usize| -> Option<(Ymd, Ymd, u32, bool)> {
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
                        !mob_period_by_days && mob_extra_by_days_default,
                    )
                };
                let rate_overrides_snap: Vec<(Ymd, i64)> = rate_overrides_m
                    .iter()
                    .copied()
                    .filter(|&(rd, _)| rd <= snapshot)
                    .collect();
                let stub_by_days = |from_d: Ymd, to_d: Ymd, p_at_to: i64, mh: &[(Ymd, i64, bool)], cap_whole: bool, whole_period_share: Option<(Ymd, Ymd, u32, bool)>| -> Result<i64, String> {
                    if p_at_to <= 0 || to_d <= from_d {
                        return Ok(0);
                    }
                    let (has_mid_split, eff_base_s, eff_rates_s) = crate::servicing::mob_period_rate_plan(
                        &rate_timeline,
                        &rate_overrides_snap,
                        effective_base_rate_m,
                        from_d,
                        to_d,
                        mob_period_by_days || bill_due_dates.last().is_some_and(|&last| from_d >= last),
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
                    let cap_allowed = !mob_period_by_days
                        || from_d.days_between(to_d) < crate::servicing::std_period_min_days(b_ppy);
                    let whole_cap = if cap_allowed && !has_mid_split && active_open_split.is_none() && cap_whole {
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
                    if ((!mob_period_by_days && !mob_extra_by_days_default)
                        || from_d.days_between(to_d) < crate::servicing::std_period_min_days(b_ppy))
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

                let calc_stub = |from_d: Ymd, to_d: Ymd, p_at_to: i64, mh: &[(Ymd, i64, bool)], cap_whole: bool, whole_period_share: Option<(Ymd, Ymd, u32, bool)>| -> Result<i64, String> {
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

                // What each bill asked for on its due date, before a later payment to principal made it smaller.
                let mut bill_rem: Vec<i64> =
                    report.bills.iter().map(|b| b.total_due_cents.saturating_add(b.cut_cents)).collect();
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
                while next_bi < bill_due_dates.len()
                    && (init_known_due_dates[next_bi] <= schedule_start
                        || (init_known_due_dates[next_bi] <= last_assessed
                            && (!mob_due_date_mode || bill_rem[next_bi] == 0)))
                {
                    next_bi += 1;
                }
                if next_bi == onboarding_unpaid_count
                    && next_bi < bill_due_dates.len()
                    && input.opening.as_ref().is_some_and(|op| {
                        (op.current_period_paid_interest_cents.is_some()
                            || op.current_period_unpaid_interest_cents.is_some())
                            && (init_known_due_dates[next_bi] > last_assessed
                                || (init_known_due_dates[next_bi] == last_assessed
                                    && op.paid_ahead_cents > 0
                                    && (op.interest_only_periods_left.unwrap_or(0) > 0
                                        || input.interest_only_periods > 0
                                        || op.open_billed_principal_cents.unwrap_or(0) > 0)))
                    })
                {
                    next_bi += 1;
                }
                // The fees of each bill that are still open: they are no principal.
                let mut fee_rem: Vec<i64> = report.bills.iter().map(|b| b.scheduled_fees_cents.max(0)).collect();
                let without_fees = |rem: &[i64], fees: &[i64]| -> Vec<i64> {
                    rem.iter().zip(fees).map(|(&r, &f)| (r - f).max(0)).collect()
                };
                let assess_bill = |bi: usize,
                                   p: i64,
                                   rem: &[i64], // what each bill still asks for, without its fees
                                   paid_now: i64,
                                   adj_from: usize,
                                   ui: &mut i64,
                                   aei: &mut i64,
                                   aer: &mut bool,
                                   last_a: &mut Ymd,
                                   mh: &[(Ymd, i64, bool)],
                                   due_override: Option<Ymd>|
                 -> Result<(), String> {
                    let due_d = due_override.unwrap_or(bill_due_dates[bi]);
                    let period_start = *last_a;
                    let sched_period = report.bills[bi].bill_no;
                    let is_skip = skipped_set.contains(&sched_period);
                    let srule = skip_rules.get(&sched_period).copied();
                    if is_skip && srule == Some(SkipInterestRule::Waived) {
                        *last_a = (*last_a).max(due_d);
                        return Ok(());
                    }
                    let basis = if mob_due_date_mode {
                        (p - mob_ob_cell.get()).max(0)
                    } else {
                        p
                    };
                    if basis > 0 && due_d > period_start {
                        let (has_mid_split, rate_at_start_m, _) = crate::servicing::mob_period_rate_plan(
                            &rate_timeline,
                            &rate_overrides_snap,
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
                    if mob_due_date_mode {
                        let next_added_later = match report.bills.get(bi + 1) {
                            None => true,
                            Some(nb) => {
                                !nb.change_ids.is_empty()
                                    && nb.change_ids.iter().all(|cid| {
                                        parsed_changes.iter().any(|&(eff_d, _, ch)| {
                                            ch.id() == cid
                                                && (eff_d > due_d
                                                    || (eff_d == due_d
                                                        && matches!(ch, ServicingChange::ReAge { .. })))
                                        })
                                    })
                                    && was_last_bill(input, due_d, bi, &nb.change_ids)
                            }
                        };
                        if !is_skip && !is_io_bi && !next_added_later {
                            // Open bills pay all unpaid interest first; the rest of what they ask for is billed principal.
                            let asked = rem[..=bi].iter().fold(-paid_now, |a, &left| a.saturating_add(left.max(0)));
                            let waiting: i64 = int_adjs[adj_from..].iter().take_while(|a| a.0 <= due_d).map(|a| a.2).sum();
                            let unpaid = ui.saturating_add(waiting).max(0);
                            mob_ob_cell.set(mob_ob_cell.get().max(asked.saturating_sub(unpaid)).min(p));
                        } else if next_added_later {
                            mob_ob_cell.set(0);
                        }
                    }
                    *last_a = (*last_a).max(due_d);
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
                                   br_slice: &[i64],
                                   adj_from: usize|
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
                                assess_bill(bi, *p, br_slice, 0, adj_from, ui, aei, aer, last_a, mh, None)?;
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
                                    assess_bill(bi, *p, br_slice, 0, adj_from, ui, aei, aer, last_a, mh, None)?;
                                }
                            }
                        }
                    }
                    Ok(())
                };

                let credit_rule = input.credit_unused_days_on_payoff;
                let mut charged_ahead: Vec<crate::servicing::ChargedAhead> = Vec::new();
                if let Some(op) = input.opening.as_ref().filter(|_| credit_rule.is_on() || mob_period_by_days) {
                    for pp in &op.prepaid_future_periods {
                        if let (Some(from), Some(due)) = (Ymd::parse(&pp.period_start), Ymd::parse(&pp.due_date)) {
                            charged_ahead.push(crate::servicing::ChargedAhead {
                                paid_on: pp.charged_on.as_deref().and_then(Ymd::parse).unwrap_or(schedule_start),
                                from,
                                due,
                                principal: pp.opening_balance_cents,
                                interest: pp.paid_interest_cents,
                                changes_seen: 0,
                            });
                        }
                    }
                    if charged_ahead.is_empty() && credit_rule.is_on() && last_assessed > schedule_start {
                        let principal = mob_basis(prin, next_bi);
                        match calc_stub(schedule_start, last_assessed, principal, &[], false, None) {
                            Ok(interest) => charged_ahead.push(crate::servicing::ChargedAhead {
                                paid_on: schedule_start,
                                from: schedule_start,
                                due: last_assessed,
                                principal,
                                interest,
                                changes_seen: 0,
                            }),
                            Err(e) => return (false, e),
                        }
                    }
                }
                if mob_period_by_days {
                    let rate_changes_now: Vec<(Ymd, i64)> = rate_overrides_m
                        .iter()
                        .copied()
                        .filter(|&(rd, _)| rd <= snapshot)
                        .collect();
                    for c in &mut charged_ahead {
                        if rate_changes_now.iter().any(|&(rd, _)| rd > c.from && rd < c.due) {
                            match calc_stub(c.from, c.due, c.principal, &[], false, None) {
                                Ok(new_int) => {
                                    let delta = new_int.saturating_sub(c.interest);
                                    if delta != 0 {
                                        unpaid_int = match crate::checked_add_i64(unpaid_int, delta, "verifyMobRateDiff") {
                                            Ok(v) => v,
                                            Err(e) => return (false, e),
                                        };
                                        c.interest = new_int;
                                    }
                                }
                                Err(e) => return (false, e),
                            }
                        }
                    }
                }
                let unused_days_credit = |day: Ymd, ahead: &[crate::servicing::ChargedAhead], mh: &[(Ymd, i64, bool)]| -> Result<i64, String> {
                    let mut credit = 0i64;
                    for c in ahead {
                        let u = c.unused_on(day, credit_rule, |c| {
                            calc_stub(c.from, day, c.principal, &mh[..c.changes_seen], true, None)
                        })?;
                        credit = crate::checked_add_i64(credit, u, "verifyMobUnusedCredit")?;
                    }
                    Ok(credit)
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
                if opening_mob_split.is_none() && opening_mob_deltas.is_empty() {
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
                // #361: Mirror RE_AGE clearing due bills on or before the re-age date (#313 Point 9).
                // With `DUE_DATE` their principal is no late bill any more, so it bears interest again from the day of the agreement on.
                macro_rules! pass_re_ages {
                    ($until:expr) => {
                        while mob_re_age_idx < mob_re_age_dates.len() && mob_re_age_dates[mob_re_age_idx] <= $until {
                            let re_d = mob_re_age_dates[mob_re_age_idx];
                            mob_re_age_idx += 1;
                            if mob_due_date_mode {
                                if let Err(e) = advance_mob(
                                    re_d, &mut prin, &mut unpaid_int, &mut mob_at_end_int, &mut mob_at_end_rel, &mut next_bi,
                                    &mut last_assessed, &mut mod_idx, &mut mod_hist, &mut paid_early,
                                    &without_fees(&bill_rem, &fee_rem), adj_idx,
                                ) {
                                    return (false, e);
                                }
                                // A bill due after that day that was paid in part already stays (#376).
                                let later = without_fees(&bill_rem, &fee_rem)
                                    .iter()
                                    .zip(bill_due_dates.iter())
                                    .take(next_bi)
                                    .filter(|(_, &dy)| dy > re_d)
                                    .fold(0i64, |a, (&left, _)| a.saturating_add(left.max(0)));
                                let open_then = mob_ob_cell.get();
                                mob_ob_cell.set(open_then.min(later));
                                push_ob_delta(&mut mod_hist, re_d, prin, prin, open_then, mob_ob_cell.get(), true);
                            }
                            for (br, &dy) in bill_rem.iter_mut().zip(bill_due_dates.iter()) {
                                if dy <= re_d {
                                    *br = 0;
                                }
                            }
                        }
                    };
                }
                // The payments of one day: what was open on the bills before them, the fees that left a gap no bill has got yet, and their cash.
                type MobGapDay = (Ymd, Vec<i64>, i64, i64, Vec<(usize, i64)>);
                let mut mob_gap_day: Option<MobGapDay> = None;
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
                            if advance_mob(cd, &mut pt, &mut uit, &mut aet, &mut aert, &mut nbit, &mut lat, &mut mit, &mut mht, &mut pet, &without_fees(&bill_rem, &fee_rem), ait).is_ok() {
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
                    pass_re_ages!(eff);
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
                        &without_fees(&bill_rem, &fee_rem),
                        adj_idx,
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
                    // #353: Defer origination fee rebate deduction until AFTER computing stub_preview on full `prin`,
                    // matching `engine_mob.rs` so the payoff check compares `net_cash >= need - mob_reb_eff`.
                    let mut mob_reb_eff = if last_mob_applied_dep_id == Some(t.deposit_id.as_str())
                        && s.origination_fee_rebate_cents > 0
                    {
                        s.origination_fee_rebate_cents
                    } else {
                        0
                    };

                    let dep_ref = dep_meta.get(t.deposit_id.as_str()).copied();
                    let is_po = dep_ref.is_some_and(|d| d.apply_to.len() == 1 && d.apply_to[0] == "PRINCIPAL");
                    if !is_po {
                        if let Some((gd, _, _, _, ref mut applied)) = mob_gap_day {
                            if gd == eff {
                                for (i, take) in applied.drain(..) {
                                    bill_rem[i] += take;
                                }
                            }
                        }
                    }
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
                        } else if credit_rule.is_on() && eff < last_assessed {
                            match unused_days_credit(eff, &charged_ahead, &mod_hist) {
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
                        let need_pre_reb = t.allocated_fees_cents + quote_int.max(0) + eff_prin;
                        let reb_for_need = mob_reb_eff.min(need_pre_reb.max(0));
                        let need = (need_pre_reb - reb_for_need).max(0);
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
                            if mob_reb_eff > 0 {
                                let off_p = mob_reb_eff.min(prin);
                                prin -= off_p;
                                let r_left = mob_reb_eff - off_p;
                                if r_left > 0 && unpaid_int > 0 {
                                    unpaid_int -= r_left.min(unpaid_int);
                                }
                                mob_reb_eff = 0;
                            }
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
                                mob_unused_credit_total = match crate::checked_add_i64(mob_unused_credit_total, extra_cr, "verifyMobUnusedCredit") {
                                    Ok(v) => v,
                                    Err(e) => return (false, e),
                                };
                                unused_credit_this_dep = match crate::checked_add_i64(unused_credit_this_dep, extra_cr, "verifyMobUnusedCredit") {
                                    Ok(v) => v,
                                    Err(e) => return (false, e),
                                };
                                unpaid_int = 0;
                            }
                            last_assessed = eff;
                            paid_early = true;
                            settled_or_near = true;
                        } else if (after_last_due && dep_pays_int_or_prin)
                            || clears_principal.is_some_and(|cash| net_cash >= cash)
                        {
                            if stub_preview > 0 {
                                unpaid_int = match crate::checked_add_i64(unpaid_int, stub_preview, "verifyMobUnpaidInt") {
                                    Ok(v) => v,
                                    Err(e) => return (false, e),
                                };
                            }
                            // When the last bill was charged ahead, its month is already charged through its due date (#324).
                            last_assessed = last_assessed.max(eff);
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
                            let known_due_dates = due_dates_known_on(eff);
                            let early_win_bi = |bi: usize| -> bool {
                                bi < known_due_dates.len()
                                    && dep_win > 0
                                    && {
                                        let de = eff.days_between(known_due_dates[bi]);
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
                                let near_payoff_skips_early = if stub_preview <= 0 && pays("PRINCIPAL") {
                                    let next_bi_basis = mob_basis(prin, next_bi);
                                    let next_bi_int = if next_bi_basis > 0 {
                                        let next_bi_rate = rate_timeline.effective_rate_at(last_assessed);
                                        let next_bi_ppy = bill_freqs
                                            .get(next_bi)
                                            .copied()
                                            .unwrap_or(input.payment_frequency)
                                            .periods_per_year_u32();
                                        let num = (next_bi_basis as i128).saturating_mul(next_bi_rate as i128);
                                        let den = (next_bi_ppy as i128) * 1_000_000i128;
                                        crate::rounding::round_rational(num, den, input.rounding_mode) as i64
                                    } else {
                                        0
                                    };
                                    next_bi_int > 0
                                        && clears_principal
                                            .is_some_and(|cash| net_cash + next_bi_int > cash.min(need_pre_reb))
                                } else {
                                    false
                                };
                                if !near_payoff_skips_early {
                                    let assessed_cutoff = eff.max(last_assessed);
                                    let has_unpaid_past = bill_rem
                                        .iter()
                                        .zip(bill_due_dates.iter())
                                        .any(|(&r, &dy)| dy <= assessed_cutoff && r > 0);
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
                                            .filter(|&(_, &dy)| dy <= assessed_cutoff)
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
                                        let mut ahead = crate::servicing::ChargedAhead {
                                            paid_on: eff,
                                            from: last_assessed,
                                            due: last_assessed,
                                            principal: mob_basis(prin, bi),
                                            interest: -unpaid_int - mob_at_end_int,
                                            changes_seen: mod_hist.len(),
                                        };
                                        next_bi += 1;
                                        if let Err(e) = assess_bill(
                                            bi,
                                            prin,
                                            &without_fees(&bill_rem, &fee_rem),
                                            early_int_paid + early_prin_paid,
                                            int_adjs.len(),
                                            &mut unpaid_int,
                                            &mut mob_at_end_int,
                                            &mut mob_at_end_rel,
                                            &mut last_assessed,
                                            &mod_hist,
                                            Some(known_due_dates[bi]),
                                        ) {
                                            return (false, e);
                                        }
                                        ahead.due = last_assessed;
                                        ahead.interest += unpaid_int + mob_at_end_int;
                                        charged_ahead.push(ahead);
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
                                            let mut ahead = crate::servicing::ChargedAhead {
                                                paid_on: eff,
                                                from: last_assessed,
                                                due: last_assessed,
                                                principal: mob_basis(prin, bi),
                                                interest: -unpaid_int - mob_at_end_int,
                                                changes_seen: mod_hist.len(),
                                            };
                                            next_bi += 1;
                                            if let Err(e) = assess_bill(
                                                bi,
                                                prin,
                                                &without_fees(&bill_rem, &fee_rem),
                                                early_int_paid + early_prin_paid,
                                                int_adjs.len(),
                                                &mut unpaid_int,
                                                &mut mob_at_end_int,
                                                &mut mob_at_end_rel,
                                                &mut last_assessed,
                                                &mod_hist,
                                                Some(known_due_dates[bi]),
                                            ) {
                                                return (false, e);
                                            }
                                            ahead.due = last_assessed;
                                            ahead.interest += unpaid_int + mob_at_end_int;
                                            charged_ahead.push(ahead);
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
                            fee_rem[pos] = (fee_rem[pos] - ba.allocated_fees_cents).max(0);
                        }
                    }
                    // A late fee taken out of a payment does not leave the bill open (#66, #122, #123). The own fee of a bill that was
                    // paid before it opened counts the same, and payments of one day count as one (#366, #375).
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
                    let early_bill_fees: i64 = t
                        .bill_allocations
                        .iter()
                        .filter_map(|ba| {
                            let pos = report.bills.iter().position(|b| b.bill_no == ba.bill_no)?;
                            Some(
                                ba.total_cents
                                    .saturating_sub(rem_before[pos].max(0))
                                    .clamp(0, ba.allocated_fees_cents.max(0)),
                            )
                        })
                        .fold(0i64, i64::saturating_add);
                    let own_gap = if input.fees_count_toward_delinquency || dep_is_fees_only {
                        0
                    } else {
                        (t.allocated_fees_cents - per_term_fees)
                            .max(0)
                            .saturating_add(early_bill_fees)
                    };
                    let own_cash = t.net_applied_cents.saturating_add(t.unallocated_excess_cents);
                    let (day_open, mut fee_gap, day_cash) = match mob_gap_day.take() {
                        Some((d, open, left, cash, prev_applied)) if d == eff => {
                            for (i, take) in prev_applied {
                                bill_rem[i] += take;
                            }
                            (open, own_gap.saturating_add(left), own_cash.saturating_add(cash))
                        }
                        _ => (rem_before, own_gap, own_cash),
                    };
                    let past_before: i64 = day_open
                        .iter()
                        .zip(bill_due_dates.iter())
                        .filter(|&(_, &d)| d <= eff)
                        .map(|(&r, _)| r.max(0))
                        .sum();
                    let cash_after_due = day_cash - past_before;
                    let mut applied_now_vec: Vec<(usize, i64)> = Vec::new();
                    for (i, &due) in bill_due_dates.iter().enumerate().take(bill_rem.len()) {
                        if fee_gap <= 0 {
                            break;
                        }
                        let take = fee_gap.min(bill_rem[i].max(0));
                        if due <= eff {
                            bill_rem[i] -= take;
                            fee_gap -= take;
                            if take > 0 {
                                applied_now_vec.push((i, take));
                            }
                        } else if day_open[i] > 0 {
                            if cash_after_due >= day_open[i] {
                                bill_rem[i] -= take;
                                fee_gap -= take;
                                if take > 0 {
                                    applied_now_vec.push((i, take));
                                }
                            }
                            break;
                        }
                    }
                    mob_gap_day = Some((eff, day_open, fee_gap, day_cash, applied_now_vec));
                    if mob_reb_eff > 0 {
                        let off_p = mob_reb_eff.min(prin);
                        prin -= off_p;
                        let r_left = mob_reb_eff - off_p;
                        if r_left > 0 && unpaid_int > 0 {
                            unpaid_int -= r_left.min(unpaid_int);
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
                        if advance_mob(cd, &mut pt, &mut uit, &mut aet, &mut aert, &mut nbit, &mut lat, &mut mit, &mut mht, &mut pet, &without_fees(&bill_rem, &fee_rem), ait).is_ok() {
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
                pass_re_ages!(snapshot);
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
                    &without_fees(&bill_rem, &fee_rem),
                    adj_idx,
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
                    } else if credit_rule.is_on() && snapshot < last_assessed {
                        match unused_days_credit(snapshot, &charged_ahead, &mod_hist) {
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
                let trace_overpayment = match sum_active_trace_overpayment(report, "Overflow summing MONTHLY_ON_BALANCE trace excess.") {
                    Ok(v) => v,
                    Err(e) => return (false, e),
                };
                let opening_overpay = input
                    .opening
                    .as_ref()
                    .map_or(0, |o| o.unallocated_overpayment_cents.max(0));
                let expected_overpay = trace_overpayment.checked_add(opening_overpay);
                if prin != s.remaining_principal_cents
                    || eff_unpaid_int != s.accrued_interest_to_snapshot_cents
                    || mob_unused_credit_total != s.unused_interest_credit_cents
                    || expected_payoff != Some(s.payoff_quote_cents)
                    || expected_overpay != Some(s.unallocated_overpayment_cents)
                    || report.highlights.overpayment_cents != s.unallocated_overpayment_cents
                {
                    return (
                        false,
                        format!(
                            "MONTHLY_ON_BALANCE ledger mismatch: expected(prin={}, unpaidInt={}, credit={}, payoff={:?}, overpay={:?}) != summary(prin={}, unpaidInt={}, credit={}, payoff={}, overpay={}).",
                            prin,
                            eff_unpaid_int,
                            mob_unused_credit_total,
                            expected_payoff,
                            expected_overpay,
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
                let trace_overpayment = match sum_active_trace_overpayment(report, "Overflow summing trace unallocated excess.") {
                    Ok(v) => v,
                    Err(e) => return (false, e),
                };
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
                        let billed_sched_int_le: i64 = report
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
                        // After a payment past the last due date interest runs by the day and is on no bill (#283, #298.7).
                        let by_day_int: i64 = report
                            .accrual_lines
                            .iter()
                            .filter(|l| l.note.as_deref() == Some("Amortized post-near-payoff accrual"))
                            .map(|l| l.interest_cents)
                            .fold(0i64, i64::saturating_add);
                        // Unpaid due bills trimmed by Pass 2 in projection.rs reduce scheduled_interest_cents
                        // below contractual accrual; count that trimmed interest explicitly (#298.7, issue_156).
                        let mut prev_cl = input.principal_cents;
                        let mut credit_trimmed_on_bills = 0i64;
                        // The same on due bills that are paid in part. An early payment can also be why such a bill has less
                        // interest, so it only counts for the part of the credit that is not found elsewhere.
                        let mut maybe_trimmed_on_part_paid = 0i64;
                        // The day most of the loan was paid before its last due date. All interest to that day is paid first, and from then on what
                        // is left bears interest by the day: the credit is what the contract charges less what was paid and what
                        // is still owed, whatever the bills show.
                        let early = report
                            .accrual_lines
                            .iter()
                            .filter(|l| {
                                l.note.as_deref() == Some("Amortized near-payoff settlement")
                                    // paid off in full on that day, and only a fee is owed since
                                    || (l.note.as_deref() == Some("Amortized post-near-payoff accrual")
                                        && l.principal_cents == 0)
                            })
                            .filter_map(|l| Ymd::parse(&l.from_date).map(|d| (d, l.principal_cents)))
                            .min_by_key(|&(d, _)| d)
                            .filter(|&(t, _)| {
                                report
                                    .bills
                                    .iter()
                                    .filter_map(|b| Ymd::parse(&b.due_date))
                                    .any(|d| d >= t)
                            });
                        let paid_early_on: Option<Ymd> = early.map(|(t, _)| t);
                        let left_then = early.map_or(0, |(_, principal)| principal);
                        let accrue = |cents: i64, from: Ymd, to: Ymd| {
                            accrue_across_rates_and_anchors(
                                cents,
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
                            )
                            .map(|(v, _)| v)
                            .unwrap_or(0)
                        };
                        let mut charged_until_then = 0i64;
                        for b in &report.bills {
                            let is_due = Ymd::parse(&b.due_date).is_some_and(|d| d <= snapshot);
                            let part_paid = b.total_paid_cents > 0 && b.remaining_due_cents > 0;
                            if let (Some(t), Some(ps), Some(pd)) =
                                (paid_early_on, Ymd::parse(&b.period_start), Ymd::parse(&b.due_date))
                            {
                                // (a bill that only holds what was left after that payment got it on that day)
                                if ps < t && pd > ps && b.opening_balance_cents > left_then {
                                    let to = pd.min(t);
                                    charged_until_then =
                                        charged_until_then.saturating_add(accrue(b.opening_balance_cents, ps, to));
                                    for bm in input.balance_modifications.iter().filter(|bm| is_known(&bm.entered_date)) {
                                        if let Some(d) = Ymd::parse(&bm.effective_date).filter(|&d| d >= ps && d < to) {
                                            charged_until_then =
                                                charged_until_then.saturating_add(accrue(bm.amount_cents, d, to));
                                        }
                                    }
                                }
                            }
                            if is_due && b.opening_balance_cents > 0 && (b.total_paid_cents == 0 || part_paid) {
                                if let (Some(ps), Some(pd)) =
                                    (Ymd::parse(&b.period_start), Ymd::parse(&b.due_date))
                                {
                                    if pd > ps {
                                        let split_ad = (input.balance_modifications.is_empty()
                                            && b.opening_balance_cents < prev_cl)
                                            .then(|| {
                                                adjs_le
                                                    .iter()
                                                    .filter(|&&(d, c)| c < 0 && d > ps && d < pd)
                                                    .map(|&(d, _)| d)
                                                    .min()
                                            })
                                            .flatten();
                                        let exp_bi = if let Some(ad) = split_ad {
                                            let pre = accrue_across_rates_and_anchors(
                                                prev_cl,
                                                ps,
                                                ad,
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
                                            .unwrap_or(0);
                                            let post = accrue_across_rates_and_anchors(
                                                b.opening_balance_cents,
                                                ad,
                                                pd,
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
                                            .unwrap_or(0);
                                            pre.saturating_add(post)
                                        } else {
                                            accrue_across_rates_and_anchors(
                                                b.opening_balance_cents,
                                                ps,
                                                pd,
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
                                        };
                                        let less = (exp_bi - b.scheduled_interest_cents).max(0);
                                        if part_paid {
                                            maybe_trimmed_on_part_paid = maybe_trimmed_on_part_paid.saturating_add(less);
                                        } else {
                                            credit_trimmed_on_bills = credit_trimmed_on_bills.saturating_add(less);
                                        }
                                    }
                                }
                            }
                            prev_cl = b.closing_balance_cents;
                        }
                        let gross_unpaid_int = billed_sched_int_le
                            .saturating_add(credit_trimmed_on_bills)
                            .saturating_add(stub_int)
                            .saturating_add(by_day_int)
                            .saturating_sub(s.total_paid_interest_cents)
                            .max(0);
                        let (gross_unpaid_int, credit_shifted_on_bills) = if paid_early_on.is_some() {
                            (
                                charged_until_then
                                    .saturating_add(by_day_int)
                                    .saturating_sub(s.total_paid_interest_cents),
                                0,
                            )
                        } else {
                            (gross_unpaid_int, credit_shifted_on_bills)
                        };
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
                        // What a fee took of a payment is asked for again on a later bill and shown there as interest.
                        let maybe_asked_again = if paid_early_on.is_some() {
                            0
                        } else {
                            report
                                .bills
                                .iter()
                                .map(|b| b.late_fee_credit_cents.max(0))
                                .fold(0i64, i64::saturating_add)
                        };
                        // Principal that a paid fee pushed off earlier bills and the last paid bill asks for on top (#277)
                        // looks like interest turned into principal, but is none.
                        let maybe_asked_on_top = if paid_early_on.is_some() {
                            0
                        } else {
                            report
                                .bills
                                .iter()
                                .rfind(|b| b.total_paid_cents > 0)
                                .map_or(0, |b| {
                                    let own = b
                                        .opening_balance_cents
                                        .saturating_add(b.balance_mod_cents)
                                        .saturating_sub(b.closing_balance_cents);
                                    (b.scheduled_principal_cents - own.max(0)).max(0)
                                })
                                .min(credit_shifted_on_bills)
                                .min(
                                    report
                                        .fee_ledger
                                        .iter()
                                        .map(|f| f.paid_cents.max(0))
                                        .fold(0i64, i64::saturating_add),
                                )
                        };
                        // A payoff in full lowers by the credit what is paid as interest, and the report shows the same credit as unused.
                        let shown_twice = if early.is_some() && left_then == 0 {
                            s.unused_interest_credit_cents
                        } else {
                            0
                        };
                        if shown_twice > (-net_adj).max(0) {
                            return (
                                false,
                                format!(
                                    "AMORTIZED unusedInterestCreditCents ({}¢) exceeds total negative interest adjustments ({}¢).",
                                    shown_twice,
                                    (-net_adj).max(0)
                                ),
                            );
                        }
                        let total_credit_applied = total_credit_applied.saturating_sub(shown_twice);
                        let total_credit_applied = total_credit_applied
                            .saturating_add(
                                expected_credit
                                    .saturating_sub(total_credit_applied)
                                    .clamp(0, maybe_trimmed_on_part_paid),
                            )
                            .saturating_sub(
                                total_credit_applied
                                    .saturating_sub(expected_credit)
                                    .clamp(0, maybe_asked_again.saturating_add(maybe_asked_on_top)),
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
            let mut beyond_period = 0i64;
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
                    if due == snapshot && b.scheduled_principal_cents == 0 {
                        beyond_period = (b.scheduled_interest_cents - total_available).clamp(0, rem_int);
                    }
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
            let due_bills = &report.bills[..next_bill_idx.min(report.bills.len())];
            let due_unpaid_prin: i64 = due_bills
                .iter()
                .map(|db| (db.scheduled_principal_cents - db.paid_principal_cents).max(0))
                .fold(0i64, i64::saturating_add);
            // When the due bills hold all principal, a later bill only shows what a fee will push off them: it has no balance yet.
            let fee_credit_prin: i64 = due_bills
                .iter()
                .map(|db| db.late_fee_credit_cents.max(0))
                .fold(0i64, i64::saturating_add)
                .saturating_sub(net_bill_int_gap.max(0));
            // A later bill shows what fees pushed off earlier ones, or will once they are paid, as its interest. On its due
            // date that is still principal.
            let unpaid_dated_fees: i64 = report
                .fee_ledger
                .iter()
                .map(|f| f.remaining_unpaid_cents.max(0))
                .fold(0i64, i64::saturating_add);
            unpaid_billed_interest -= beyond_period.min(fee_credit_prin.max(0).saturating_add(unpaid_dated_fees));
            let all_on_due_bills =
                future_prepaid_prin == 0 && due_unpaid_prin.saturating_add(fee_credit_prin) >= rem_prin_raw;
            let next_bill = report.bills.get(next_bill_idx).filter(|b| {
                b.opening_balance_cents > 0 && (b.scheduled_principal_cents > 0 || !all_on_due_bills)
            });
            // #371: A rate that changes after the snapshot plans the open bill again. What is owed today counts on the bill without it.
            let without_later = next_bill
                .and_then(|b| open_bill_without_later_rates(input, snapshot, Ymd::parse(&b.due_date)?, next_bill_idx));
            let next_bill = next_bill.map(|b| without_later.as_ref().unwrap_or(b));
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
            let mut added_since_last_bill = false;
            let stub_basis_prin = if rem_prin_raw > 0 {
                if let Some(b) = next_bill {
                    inside = crate::servicing::split_period_mods(&since, b.balance_mod_cents).0.iter().map(|m| m.1).sum();
                    b.opening_balance_cents
                } else if let Some(cb) = prev_closing_fallback {
                    inside = 0;
                    cb
                } else {
                    // #245 Q1 / ADR 0016: Match `helpers.rs`: while an unpaid $0.00 tail bill remains
                    // ahead of `snapshot` and due bills already cover all remaining principal, do not
                    // accrue phantom stub interest before `maturityDate` (term's last due date).
                    if next_bill_idx < report.bills.len() && due_unpaid_prin.saturating_add(fee_credit_prin) > 0 {
                        // Only what was added since the last due date bears interest, from its own day.
                        since = bal_mods_all
                            .iter()
                            .copied()
                            .filter(|&(md, _)| md >= accrual_anchor && md <= snapshot)
                            .collect();
                        inside = 0;
                        added_since_last_bill = true;
                        0
                    } else {
                        // What interest-only bills gave back when they went down is principal paid, too.
                        let io_moved = net_bill_int_gap.saturating_neg().max(0);
                        rem_prin_raw
                            .saturating_sub(io_moved)
                            .max(0)
                            .saturating_add(future_prepaid_prin)
                    }
                }
            } else {
                0
            };
            let in_waived_month = waived_months.iter().any(|&(a, b)| accrual_anchor >= a && snapshot <= b);
            let (stub_unpaid, excess_future_prepaid) = if !in_waived_month
                && snapshot > accrual_anchor
                && (stub_basis_prin > 0 || (added_since_last_bill && !since.is_empty()))
            {
                // An advance or a reduction since the last due date counts from its own day.
                if let Some(b) = next_bill {
                    // So does principal paid ahead, when the bills were rebuilt after it (#318).
                    // Walk bills[0..=last_billed_idx] to track EXACT unshown earlier extra principal
                    // (consuming any drop already absorbed by an earlier rebuild so already-absorbed
                    // payments cannot match a later rebuild — tamper-tight).
                    let before = last_billed_idx
                        .and_then(|li| report.bills.get(li))
                        .map_or(input.principal_cents, |p| p.closing_balance_cents);
                    type DateDelta = (Ymd, i64);
                    let (earlier, ahead): (Vec<DateDelta>, Vec<DateDelta>) = report
                        .deposit_traces
                        .iter()
                        .filter(|t| t.active && t.applied_as_of_snapshot)
                        .filter_map(|t| {
                            let d = Ymd::parse(&t.effective_date)?;
                            let cents = if t.bill_allocations.is_empty() {
                                t.allocated_principal_cents
                            } else {
                                t.excess_to_principal_cents
                            };
                            (cents > 0).then_some((d, -cents))
                        })
                        .partition(|&(d, _)| d <= accrual_anchor);
                    let mut unshown_earlier = 0i64;
                    if let Some(op) = input.opening.as_ref() {
                        if let Some(sched_p) = op.scheduled_principal_cents {
                            let open_diff = op.principal_cents.saturating_sub(sched_p);
                            if open_diff < 0 {
                                unshown_earlier = unshown_earlier.saturating_add(open_diff);
                            }
                        }
                    }
                    if !earlier.is_empty() || unshown_earlier < 0 {
                        if let Some(li) = last_billed_idx {
                            let walk_start = if li >= onboarding_unpaid_count {
                                onboarding_unpaid_count
                            } else {
                                0
                            };
                            let mut prev_close = input
                                .opening
                                .as_ref()
                                .and_then(|op| op.scheduled_principal_cents)
                                .unwrap_or(input.principal_cents);
                            let mut prev_due: Option<Ymd> = None;
                            for kb in &report.bills[walk_start..=li] {
                                let k_due = Ymd::parse(&kb.due_date);
                                let expected_open = prev_close.saturating_add(kb.balance_mod_cents);
                                let drop_here = (kb.opening_balance_cents - expected_open).min(0);
                                if drop_here < 0 && unshown_earlier < 0 {
                                    let consumed = drop_here.max(unshown_earlier);
                                    unshown_earlier -= consumed;
                                }
                                if let Some(kd) = k_due {
                                    for &(ed, ec) in &earlier {
                                        let after_prev = prev_due.is_none_or(|pd| ed > pd);
                                        if after_prev && ed <= kd {
                                            unshown_earlier = unshown_earlier.saturating_add(ec);
                                        }
                                    }
                                    prev_due = Some(kd);
                                }
                                prev_close = kb.closing_balance_cents;
                            }
                        } else {
                            unshown_earlier = earlier
                                .iter()
                                .map(|m| m.1)
                                .fold(unshown_earlier, i64::saturating_add);
                        }
                    }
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
                    let paid = |n: usize| ahead[..n].iter().map(|m| m.1).sum::<i64>();
                    if let Some(n) = (1..=ahead.len()).rev().find(|&n| {
                        let pn = paid(n);
                        pn == absorbed || (unshown_earlier < 0 && pn.saturating_add(unshown_earlier) == absorbed)
                    }) {
                        since.extend_from_slice(&ahead[..n]);
                        since.sort_by_key(|&(d, _)| d);
                        inside += paid(n);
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
            let trace_overpayment = match sum_active_trace_overpayment(report, "Overflow summing amortized trace unallocated excess.") {
                Ok(v) => v,
                Err(e) => return (false, e),
            };
            let opening_overpay = input
                .opening
                .as_ref()
                .map_or(0, |o| o.unallocated_overpayment_cents.max(0));
            let expected_overpayment = trace_overpayment
                .checked_add(expected_prepaid_overpayment)
                .and_then(|v| v.checked_add(opening_overpay));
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
