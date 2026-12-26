use super::helpers::*;
use super::late_fees::*;
use super::rate_timeline::*;
use super::refunds_and_reopen::*;
use super::post_loop::*;
use super::handoff::build_closing_handoff;
use super::projection::{build_forecast_and_summary, classify_bills_and_payoff};
use super::types::*;
use crate::calendar::{
    days_across_anchors, encode_icma_anchor,
    encode_us30_anchor, moved_period_takes_new_due_day, resolve_rate_millionths,
    try_interest_cents_exact, us30_period_clamps_31st, us30_rest_clamps_31st,
    DayCountConvention,
};
use crate::date::{days_in_month, Ymd};
use crate::dsi::{
    accrue_across_rates_and_anchors, accrue_across_rates_and_anchors_with_carry,
    accrue_across_rates_exact, accrue_within_billing_period, AccrualStretchLine, DsiExactCarry,
    DsiInterestRoundingRule, WithinBillingPeriodAccrual,
};
use crate::rounding::round_rational;
use crate::tila::{
    generate_tila_disclosure_dated_multi_advance, TilaDisclosure, TilaPaymentRow,
};
use crate::{checked_add_i64, checked_sub_i64, i128_to_i64_checked, MAX_MONETARY_CENTS};
use std::collections::{HashMap, HashSet};

pub fn evaluate_servicing_loan(input: &ServicingLoanInput) -> Result<ServicingEvaluationReport, String> {
    if let Some(op) = input.opening.as_ref() {
        if op.pending_changes.len() > 500 {
            return Err("opening.pendingChanges exceeds maximum supported length of 500".into());
        }
    }
    let merged = with_pending_changes(input);
    let input: &ServicingLoanInput = &merged;
    validate_amounts_asked(input)?;
    let mut report = evaluate_servicing_loan_inner(input, false, None, None, None)?;
    let wants_asked = input
        .include
        .as_ref()
        .is_none_or(|list| list.contains(&ServicingReportSection::AmountsAsked));
    if wants_asked && !input.amounts_asked.is_empty() {
        report.amounts_asked = check_amounts_asked(input)?;
    }
    Ok(report)
}

pub(crate) fn evaluate_servicing_loan_with_opts(
    input: &ServicingLoanInput,
    skip_projection: bool,
) -> Result<ServicingEvaluationReport, String> {
    evaluate_servicing_loan_inner(input, skip_projection, None, None, None)
}

pub(crate) fn evaluate_servicing_loan_post_snapshot_replay(
    input: &ServicingLoanInput,
    post_snapshot_dep_start: Option<usize>,
) -> Result<ServicingEvaluationReport, String> {
    evaluate_servicing_loan_inner(input, false, None, None, post_snapshot_dep_start)
}

pub(super) fn evaluate_servicing_loan_inner(
    input: &ServicingLoanInput,
    skip_projection: bool,
    mut payoff_out: Option<(Ymd, &mut Option<Vec<PayoffScheduleDay>>)>,
    mut late_fee_hook: Option<&mut LateFeeCutoffHook<'_>>,
    post_snapshot_dep_start: Option<usize>,
) -> Result<ServicingEvaluationReport, String> {
    if let Some(op) = input.opening.as_ref() {
        if op.pending_changes.len() > 500 {
            return Err("opening.pendingChanges exceeds maximum supported length of 500".into());
        }
    }
    let merged_input = with_pending_changes(input);
    let input: &ServicingLoanInput = &merged_input;
    let start = Ymd::parse(&input.start_date)
        .ok_or_else(|| format!("Invalid startDate: {}", input.start_date))?;
    let snapshot = Ymd::parse(&input.snapshot_date)
        .ok_or_else(|| format!("Invalid snapshotDate: {}", input.snapshot_date))?;
    let as_known_on = match &input.as_known_on_date {
        Some(s) if !s.trim().is_empty() => {
            Some(Ymd::parse(s).ok_or_else(|| format!("Invalid asKnownOnDate: {}", s))?)
        }
        _ => None,
    };

    // Report section projection helper (#90)
    let wants_section = |sec: ServicingReportSection| -> bool { wants_report_section(input, sec) };
    let mut warnings: Vec<ServicingWarning> = Vec::new();
    let agreement_warnings_cell: std::cell::RefCell<Vec<ServicingWarning>> = std::cell::RefCell::new(Vec::new());

    // Issue #178: `regularPaymentsCountFrom: 'DUE_DATE'` is defined only for `MONTHLY_ON_BALANCE`.
    if input.regular_payments_count_from == RegularPaymentCountRule::DueDate
        && input.billing_model != BillingModel::MonthlyOnBalance
    {
        return Err(
            "regularPaymentsCountFrom: 'DUE_DATE' is only supported for MONTHLY_ON_BALANCE".into(),
        );
    }
    // Issue #102: reject snapshotDate before loan startDate (unless opening.asOf overrides below)
    if input.opening.is_none() && snapshot < start {
        return Err(format!(
            "snapshotDate {} precedes loan startDate {}",
            snapshot, start
        ));
    }
    if input
        .late_fee_rule
        .as_ref()
        .is_some_and(|r| r.max_occurrences_per_period > 1)
    {
        return Err(
            "lateFeeRule.maxOccurrencesPerPeriod must be 0 or 1 (at most one late fee per bill is supported)"
                .into(),
        );
    }

    // Issue #102: reject duplicate non-empty IDs within any input list
    validate_unique_ids(input.deposits.iter().map(|d| d.id.as_str()), "deposits")?;
    validate_unique_ids(input.fees.iter().map(|f| f.id.as_str()), "fees")?;
    validate_unique_ids(
        input.interest_adjustments.iter().map(|a| a.id.as_str()),
        "interestAdjustments",
    )?;
    validate_unique_ids(
        input.balance_modifications.iter().map(|b| b.id.as_str()),
        "balanceModifications",
    )?;
    validate_unique_ids(
        input.changes.iter().map(|ch| match ch {
            ServicingChange::Skip { id, .. }
            | ServicingChange::DueDate { id, .. }
            | ServicingChange::Payment { id, .. }
            | ServicingChange::Rate { id, .. }
            | ServicingChange::Term { id, .. }
            | ServicingChange::AccrualSuspend { id, .. }
            | ServicingChange::AccrualResume { id, .. }
            | ServicingChange::Forgive { id, .. }
            | ServicingChange::ReAge { id, .. }
            | ServicingChange::Cancel { id, .. }
            | ServicingChange::AddToPrincipal { id, .. }
            | ServicingChange::SetAside { id, .. }
            | ServicingChange::Modify { id, .. }
            | ServicingChange::Frequency { id, .. } => id.as_str(),
        }),
        "changes",
    )?;
    for dep in &input.deposits {
        validate_unique_ids(
            dep.refunds.iter().map(|r| r.id.as_str()),
            &format!("deposits[{}].refunds", dep.id),
        )?;
    }

    if let Some(ref rule) = input.late_fee_rule {
        for h in &rule.custom_holidays {
            Ymd::parse(h).ok_or_else(|| format!("Invalid lateFeeRule.customHolidays date: {}", h))?;
        }
    }
    if !(1..=MAX_MONETARY_CENTS).contains(&input.principal_cents) {
        return Err(format!("principalCents must be 1..{}", MAX_MONETARY_CENTS));
    }
    if !(0..=MAX_MONETARY_CENTS).contains(&input.origination_fee_cents) {
        return Err(format!(
            "originationFeeCents must be 0..{}",
            MAX_MONETARY_CENTS
        ));
    }
    if !(0..=MAX_MONETARY_CENTS).contains(&input.small_balance_cents) {
        return Err(format!(
            "smallBalanceCents must be 0..{}",
            MAX_MONETARY_CENTS
        ));
    }
    if !(0..=MAX_MONETARY_CENTS).contains(&input.delinquency_threshold_cents) {
        return Err(format!(
            "delinquencyThresholdCents must be 0..{}",
            MAX_MONETARY_CENTS
        ));
    }
    if input.waterfall_scope == Some(WaterfallScope::PerBill)
        && matches!(
            input.billing_model,
            BillingModel::DailySimpleInterest | BillingModel::MonthlyOnBalance
        )
    {
        return Err(
            "waterfallScope 'PER_BILL' is only supported for AMORTIZED loans; DAILY_SIMPLE_INTEREST and MONTHLY_ON_BALANCE always collect accrued/overdue interest before principal (ALL_DUE_BILLS). Omit waterfallScope or set 'ALL_DUE_BILLS'."
                .into(),
        );
    }
    if let Some(cp) = input.contract_payment_cents {
        if !(1..=MAX_MONETARY_CENTS).contains(&cp) {
            return Err(format!("contractPaymentCents must be 1..{}", MAX_MONETARY_CENTS));
        }
    }
    // Issue #87: frequency-aware default early-payment window (15 Monthly, 7 SemiMonthly/BiWeekly, 3 Weekly)
    let early_window_days = input
        .early_payment_window_days
        .unwrap_or_else(|| input.payment_frequency.default_early_payment_window_days());
    if early_window_days > 365 {
        return Err("earlyPaymentWindowDays must be 0..=365".into());
    }

    // Issue #91: validate optional firstDueDate, dueDay, dueDays
    let first_due_ymd = match &input.first_due_date {
        Some(s) if !s.trim().is_empty() => {
            let d = Ymd::parse(s).ok_or_else(|| format!("Invalid firstDueDate: {}", s))?;
            if d <= start {
                return Err(format!(
                    "firstDueDate {} must be strictly after startDate {}",
                    d, start
                ));
            }
            Some(d)
        }
        _ => None,
    };
    if let Some(dd) = input.due_day {
        if !(1..=31).contains(&dd) {
            return Err(format!("dueDay {} must be 1..=31", dd));
        }
        if let Some(fd) = first_due_ymd {
            if input.payment_frequency == PaymentFrequency::Monthly {
                let expected = dd.min(days_in_month(fd.year, fd.month));
                if fd.day != expected {
                    return Err(format!(
                        "dueDay {} does not match firstDueDate {} (expected day {})",
                        dd, fd, expected
                    ));
                }
            }
        }
    }
    let normalized_input_due_days: Option<[u8; 2]> = match input.due_days {
        Some([a, b]) => {
            if !(1..=31).contains(&a) || !(1..=31).contains(&b) || a == b {
                return Err(format!(
                    "dueDays [{}, {}] must contain two distinct days in 1..=31",
                    a, b
                ));
            }
            Some([a.min(b), a.max(b)])
        }
        None => None,
    };

    let base_rate_m_raw = resolve_rate_millionths(input.annual_rate_bps, input.annual_rate_pct)?;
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
    let base_rate_m = clamp_rate_m(base_rate_m_raw);

    // Issue #86: 40-year payment limit per frequency (480 Monthly, 960 SemiMonthly, 1040 BiWeekly, 2080 Weekly)
    let max_payments = input.payment_frequency.max_payments();
    let mut total_terms = input
        .term_months
        .checked_add(input.term_extension_months)
        .ok_or_else(|| "Total payments overflowed u32".to_string())?;
    if total_terms == 0 || total_terms > max_payments {
        return Err(format!(
            "Total payments must be 1..{} for {:?} (40-year limit)",
            max_payments, input.payment_frequency
        ));
    }
    if input.interest_only_periods >= total_terms {
        return Err("interestOnlyPeriods must be less than total payments".into());
    }
    let balloon_cents = input.balloon_payment_cents.unwrap_or(0);
    if balloon_cents < 0 || balloon_cents >= input.principal_cents {
        return Err("balloonPaymentCents must be >= 0 and < principalCents".into());
    }

    validate_bucket_list(&input.custom_waterfall, "customWaterfall")?;

    // Parse mid-life onboarding state (#35, #52, #69, #81, #85, #96) if present
    let opening_parsed: Option<ParsedOpening<'_>> = if let Some(op) = &input.opening {
        let op_as_of = Ymd::parse(&op.as_of)
            .ok_or_else(|| format!("Invalid opening.asOf: {}", op.as_of))?;
        if snapshot < op_as_of {
            return Err(format!(
                "snapshotDate {} precedes opening.asOf {}",
                snapshot, op_as_of
            ));
        }
        let op_next_due = if op.payments_left == 0 && op.next_due_date.trim().is_empty() {
            None
        } else {
            Some(
                Ymd::parse(&op.next_due_date)
                    .ok_or_else(|| format!("Invalid opening.nextDueDate: {}", op.next_due_date))?,
            )
        };
        if !(0..=MAX_MONETARY_CENTS).contains(&op.principal_cents)
            || !(-MAX_MONETARY_CENTS..=MAX_MONETARY_CENTS).contains(&op.unpaid_interest_cents)
            || !(0..=MAX_MONETARY_CENTS).contains(&op.accrued_since_due_date_cents)
            || !(0..=MAX_MONETARY_CENTS).contains(&op.paid_ahead_cents)
            || !(0..=MAX_MONETARY_CENTS).contains(&op.unpaid_fees_cents)
            || !(0..=MAX_MONETARY_CENTS).contains(&op.set_aside_cents)
            || !(0..=MAX_MONETARY_CENTS).contains(&op.next_bill_deferred_interest_cents)
            || !(0..=MAX_MONETARY_CENTS).contains(&op.at_end_deferred_interest_cents)
        {
            return Err("Opening balance fields out of supported range".into());
        }
        if let Some(sp) = op.scheduled_principal_cents {
            if !(0..=MAX_MONETARY_CENTS).contains(&sp) {
                return Err("opening.scheduledPrincipalCents out of supported range".into());
            }
        }
        if let Some(dd) = op.due_day {
            if !(1..=31).contains(&dd) {
                return Err("opening.dueDay must be 1..=31".into());
            }
        }
        let op_due_days = match op.due_days {
            Some([a, b]) => {
                if !(1..=31).contains(&a) || !(1..=31).contains(&b) || a == b {
                    return Err("opening.dueDays must contain two distinct days in 1..=31".into());
                }
                Some([a.min(b), a.max(b)])
            }
            None => None,
        };
        if let Some(ca) = op.current_period_anchor_day {
            if !(1..=31).contains(&ca) {
                return Err("opening.currentPeriodAnchorDay must be 1..=31".into());
            }
        }
        if let Some(ref sd) = op.current_period_split_date {
            if !sd.trim().is_empty() && Ymd::parse(sd).is_none() {
                return Err(format!("Invalid opening.currentPeriodSplitDate: {}", sd));
            }
        }
        if let Some(psi) = op.current_period_pre_split_interest_cents {
            if !(0..=MAX_MONETARY_CENTS).contains(&psi) {
                return Err("opening.currentPeriodPreSplitInterestCents out of supported range".into());
            }
        }
        if let Some(psi) = op.current_period_pre_split_whole_share_interest_cents {
            if !(0..=MAX_MONETARY_CENTS).contains(&psi) {
                return Err("opening.currentPeriodPreSplitWholeShareInterestCents out of supported range".into());
            }
        }
        if let Some(sp) = op.current_period_stub_principal_cents {
            if !(0..=MAX_MONETARY_CENTS).contains(&sp) {
                return Err("opening.currentPeriodStubPrincipalCents out of supported range".into());
            }
        }
        if let Some(rp) = op.regular_payment_cents {
            if !(0..=MAX_MONETARY_CENTS).contains(&rp) {
                return Err("opening.regularPaymentCents out of supported range".into());
            }
        }
        if let Some(si) = op.current_period_scheduled_interest_cents {
            if !(0..=MAX_MONETARY_CENTS).contains(&si) {
                return Err("opening.currentPeriodScheduledInterestCents out of supported range".into());
            }
        }
        if let Some(own_pct) = op.current_period_annual_rate_pct {
            // Unconditionally validate rate bounds fail-closed (#168 audit fix).
            resolve_rate_millionths(0, Some(own_pct))?;
        }
        if let Some(own) = op.current_period_unpaid_interest_cents {
            if !(0..=MAX_MONETARY_CENTS).contains(&own) {
                return Err("opening.currentPeriodUnpaidInterestCents out of supported range".into());
            }
        }
        if op.prepaid_future_periods.len() > 1200 {
            return Err("opening.prepaidFuturePeriods exceeds maximum supported length of 1200".into());
        }
        for pp in &op.prepaid_future_periods {
            let ps = Ymd::parse(&pp.period_start)
                .ok_or_else(|| format!("Invalid opening.prepaidFuturePeriods periodStart: {}", pp.period_start))?;
            let dd = Ymd::parse(&pp.due_date)
                .ok_or_else(|| format!("Invalid opening.prepaidFuturePeriods dueDate: {}", pp.due_date))?;
            if ps >= dd {
                return Err(format!(
                    "opening.prepaidFuturePeriods periodStart {} must precede dueDate {}",
                    pp.period_start, pp.due_date
                ));
            }
            if !(0..=MAX_MONETARY_CENTS).contains(&pp.opening_balance_cents)
                || !(0..=MAX_MONETARY_CENTS).contains(&pp.paid_interest_cents)
            {
                return Err("opening.prepaidFuturePeriods amounts out of supported range".into());
            }
        }
        if let Some(obp) = op.open_billed_principal_cents {
            if !(0..=op.principal_cents).contains(&obp) {
                return Err("opening.openBilledPrincipalCents must be between 0 and opening.principalCents".into());
            }
        }
        if let Some(ai) = op.added_interest_cents {
            if !(0..=MAX_MONETARY_CENTS).contains(&ai) {
                return Err("opening.addedInterestCents out of supported range".into());
            }
        }
        let op_charged_through = match &op.interest_charged_through {
            Some(s) if !s.trim().is_empty() => Some(
                Ymd::parse(s)
                    .ok_or_else(|| format!("Invalid opening.interestChargedThrough: {}", s))?,
            ),
            _ => None,
        };
        let op_current_period_start = match &op.current_period_start {
            Some(s) if !s.trim().is_empty() => Some(
                Ymd::parse(s)
                    .ok_or_else(|| format!("Invalid opening.currentPeriodStart: {}", s))?,
            ),
            _ => None,
        };
        if op.payments_left > max_payments {
            return Err(format!(
                "opening.paymentsLeft must be 0..={} for {:?}",
                max_payments, input.payment_frequency
            ));
        }
        if let Some(io_l) = op.interest_only_periods_left {
            if op.payments_left > 0 && io_l > op.payments_left {
                return Err("opening.interestOnlyPeriodsLeft cannot exceed opening.paymentsLeft".into());
            }
        }
        let mut parsed_unpaid_bills = Vec::with_capacity(op.unpaid_bills.len());
        for ub in &op.unpaid_bills {
            let d = Ymd::parse(&ub.due_date)
                .ok_or_else(|| format!("Invalid opening unpaidBill dueDate: {}", ub.due_date))?;
            if !(1..=MAX_MONETARY_CENTS).contains(&ub.remaining_cents) {
                return Err("opening.unpaidBills remainingCents out of range".into());
            }
            if let Some(rp) = ub.remaining_principal_cents {
                if !(0..=ub.remaining_cents).contains(&rp) {
                    return Err("opening.unpaidBills remainingPrincipalCents out of range".into());
                }
            }
            if let Some(ri) = ub.remaining_interest_cents {
                if !(0..=ub.remaining_cents).contains(&ri) {
                    return Err("opening.unpaidBills remainingInterestCents out of range".into());
                }
            }
            if let Some(ref pds) = ub.past_due_since {
                if !pds.trim().is_empty() && Ymd::parse(pds).is_none() {
                    return Err(format!("Invalid opening unpaidBill pastDueSince: {}", pds));
                }
            }
            parsed_unpaid_bills.push((
                d,
                ub.remaining_cents,
                ub.remaining_principal_cents,
                ub.remaining_interest_cents,
            ));
        }
        let exact_carry = match (&op.accrual_carry_exact_num, &op.accrual_carry_exact_den) {
            (Some(rn_s), Some(rd_s)) => {
                let rn = rn_s
                    .parse::<i64>()
                    .map_err(|_| format!("Invalid opening.accrualCarryExactNum: {}", rn_s))?;
                let rd = rd_s
                    .parse::<i64>()
                    .map_err(|_| format!("Invalid opening.accrualCarryExactDen: {}", rd_s))?;
                if rd <= 0 {
                    return Err("opening.accrualCarryExactDen must be > 0".into());
                }
                Some(DsiExactCarry {
                    rem_num: rn,
                    rem_den: rd,
                    booked_cents: op.accrual_carry_booked_cents,
                })
            }
            _ => None,
        };
        Some(ParsedOpening {
            as_of: op_as_of,
            next_due: op_next_due,
            op,
            unpaid_bills: parsed_unpaid_bills,
            charged_through: op_charged_through,
            current_period_start: op_current_period_start,
            exact_carry,
            due_days: op_due_days,
        })
    } else {
        None
    };

    // Build order-independent two-list rate & suspension timeline (#65, #69, #99)
    let rate_timeline = build_effective_rate_timeline(input, base_rate_m, as_known_on, &clamp_rate_m)?;
    let effective_base_rate_m = rate_timeline.base_rate_m;
    let rate_overrides_m = rate_timeline.effective_schedule.clone();
    // Issue #145 Small #9 & #10: warn when floor/cap clamps a rate or opening overrides contract rate.
    if let Some(op) = &opening_parsed {
        let opening_rate_pct = op
            .op
            .permanent_annual_rate_pct
            .or_else(|| {
                if op.op.temporary_rate_until.is_none() {
                    op.op.current_annual_rate_pct
                } else {
                    None
                }
            });
        if let Some(o_pct) = opening_rate_pct {
            if let Ok(o_m) = resolve_rate_millionths(0, Some(o_pct)) {
                if clamp_rate_m(o_m) != base_rate_m {
                    warnings.push(ServicingWarning {
                        code: "OPENING_RATE_OVERRIDES_CONTRACT_RATE".into(),
                        id: None,
                        date: Some(op.op.as_of.clone()),
                        message: format!(
                            "opening rate ({:.4}%) overrides contract annual rate ({:.4}%).",
                            o_pct,
                            (base_rate_m as f64) / 10_000.0
                        ),
                    });
                }
            }
        }
    }
    let check_rate_clamp = |raw_m: i64,
                            id: Option<String>,
                            date: &str,
                            ignore_floor: bool,
                            ignore_cap: bool,
                            warnings: &mut Vec<ServicingWarning>| {
        if !ignore_floor {
            if let Some(floor) = input.rate_floor_bps {
                let floor_m = floor.saturating_mul(100);
                if raw_m < floor_m {
                    warnings.push(ServicingWarning {
                        code: "RATE_CLAMPED_TO_FLOOR".into(),
                        id: id.clone(),
                        date: Some(date.to_string()),
                        message: format!(
                            "Rate {:.4}% is below rateFloorBps ({} bps); raised to {:.4}%.",
                            (raw_m as f64) / 10_000.0,
                            floor,
                            (floor_m as f64) / 10_000.0
                        ),
                    });
                }
            }
        }
        if !ignore_cap {
            if let Some(cap) = input.rate_cap_bps {
                let cap_m = cap.saturating_mul(100);
                if raw_m > cap_m {
                    warnings.push(ServicingWarning {
                        code: "RATE_CLAMPED_TO_CAP".into(),
                        id,
                        date: Some(date.to_string()),
                        message: format!(
                            "Rate {:.4}% exceeds rateCapBps ({} bps); lowered to {:.4}%.",
                            (raw_m as f64) / 10_000.0,
                            cap,
                            (cap_m as f64) / 10_000.0
                        ),
                    });
                }
            }
        }
    };
    for ro in &input.rate_overrides {
        if !event_known_on(&ro.entered_date, as_known_on)? {
            continue;
        }
        if let Ok(raw_m) = resolve_rate_millionths(ro.annual_rate_bps, ro.annual_rate_pct) {
            check_rate_clamp(
                raw_m,
                None,
                &ro.effective_date,
                ro.ignore_floor,
                ro.ignore_cap,
                &mut warnings,
            );
        }
    }
    for ch in &input.changes {
        if let ServicingChange::Rate {
            id,
            effective_date,
            entered_date,
            annual_rate_bps,
            annual_rate_pct,
            ignore_floor,
            ignore_cap,
            ..
        } = ch
        {
            if !event_known_on(entered_date, as_known_on)? {
                continue;
            }
            if let Ok(raw_m) = resolve_rate_millionths(*annual_rate_bps, *annual_rate_pct) {
                check_rate_clamp(
                    raw_m,
                    Some(id.clone()),
                    effective_date,
                    *ignore_floor,
                    *ignore_cap,
                    &mut warnings,
                );
            }
        }
    }
    let mut rate_recalc_dates: HashMap<Ymd, RateChangePaymentRule> = HashMap::new();
    for &(d, _, _, rule) in &rate_timeline.permanent {
        rate_recalc_dates.insert(d, rule);
    }
    for &(d, u, _, rule) in &rate_timeline.temporary {
        rate_recalc_dates.insert(d, rule);
        rate_recalc_dates.insert(u, rule);
    }

    // Parse dated `changes` (#34, #40, #96, #98, #99) in chronological order, honoring `as_known_on` and `snapshot`
    let mut parsed_changes: Vec<ParsedChange<'_>> = Vec::new();
    for (idx, ch) in input.changes.iter().enumerate() {
        let (eff_str, entered) = match ch {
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
        if !event_known_on(entered, as_known_on)? {
            continue;
        }
        let eff = Ymd::parse(eff_str).ok_or_else(|| format!("Invalid change effectiveDate: {}", eff_str))?;
        parsed_changes.push(ParsedChange { eff, idx, change: ch });
    }
    parsed_changes.sort_by_key(|c| (c.eff, c.idx));

    // Lifecycle flags & dated forgiveness / cancellation / re-age / capitalization / set-aside / modify events
    let accrual_suspended_as_of_snapshot = rate_timeline.is_suspended_at(snapshot);
    let mut cancel_date_as_of: Option<Ymd> = None;
    let mut forgive_events: Vec<(Ymd, usize, i64, i64, i64, bool)> = Vec::new();
    let mut re_age_events: Vec<(Ymd, String, bool)> = Vec::new();
    #[derive(Clone, Debug)]
    struct AddToPrincipalEvent {
        eff: Ymd,
        _idx: usize,
        interest: Option<AddToPrincipalAmount>,
        fees: Option<AddToPrincipalAmount>,
    }
    #[derive(Clone, Debug)]
    struct SetAsideEvent {
        eff: Ymd,
        _idx: usize,
        principal_cents: i64,
        interest_cents: i64,
    }
    #[derive(Clone, Debug)]
    struct ModifyEvent {
        id: String,
        eff: Ymd,
        _idx: usize,
        first_due: Ymd,
        annual_rate_m: Option<i64>,
        payments: Option<u32>,
        payment_cents: Option<i64>,
        unpaid_interest: ModifyUnpaidInterestRule,
        past_due_bills: ModifyPastDueBillsRule,
        set_aside_cents: i64,
    }
    #[derive(Clone, Debug)]
    struct FrequencyEvent {
        id: String,
        eff: Ymd,
        _idx: usize,
        payment_frequency: PaymentFrequency,
        first_due: Ymd,
        due_day: Option<u8>,
        due_days: Option<[u8; 2]>,
        payments: Option<u32>,
        payment_rule: TermChangePaymentRule,
        payment_cents: Option<i64>,
    }
    let mut add_to_principal_events: Vec<AddToPrincipalEvent> = Vec::new();
    let mut set_aside_events: Vec<SetAsideEvent> = Vec::new();
    let mut modify_events: Vec<ModifyEvent> = Vec::new();
    let mut frequency_events: Vec<FrequencyEvent> = Vec::new();
    let mut rate_first_due_by_eff: HashMap<Ymd, Ymd> = HashMap::new();

    for pc in &parsed_changes {
        match pc.change {
            ServicingChange::Forgive {
                principal_cents,
                interest_cents,
                fees_cents,
                forgive_remaining,
                ..
            } => {
                if *principal_cents < 0
                    || *interest_cents < 0
                    || *fees_cents < 0
                    || *principal_cents > MAX_MONETARY_CENTS
                    || *interest_cents > MAX_MONETARY_CENTS
                    || *fees_cents > MAX_MONETARY_CENTS
                {
                    return Err("Forgive amounts must be 0..MAX_MONETARY_CENTS".into());
                }
                if pc.eff <= snapshot {
                    forgive_events.push((
                        pc.eff,
                        pc.idx,
                        *principal_cents,
                        *interest_cents,
                        *fees_cents,
                        *forgive_remaining,
                    ));
                }
            }
            ServicingChange::ReAge {
                id,
                move_missed_to_end,
                ..
            } => {
                if pc.eff <= snapshot {
                    re_age_events.push((pc.eff, id.clone(), *move_missed_to_end));
                }
            }
            ServicingChange::Cancel { .. } if pc.eff <= snapshot && cancel_date_as_of.is_none() => {
                cancel_date_as_of = Some(pc.eff);
            }
            ServicingChange::AddToPrincipal {
                interest_cents,
                fees_cents,
                ..
            } => {
                if let Some(AddToPrincipalAmount::Cents(c)) = interest_cents {
                    if !(0..=MAX_MONETARY_CENTS).contains(c) {
                        return Err("ADD_TO_PRINCIPAL interestCents out of range".into());
                    }
                }
                if let Some(AddToPrincipalAmount::Cents(c)) = fees_cents {
                    if !(0..=MAX_MONETARY_CENTS).contains(c) {
                        return Err("ADD_TO_PRINCIPAL feesCents out of range".into());
                    }
                }
                if pc.eff <= snapshot {
                    add_to_principal_events.push(AddToPrincipalEvent {
                        eff: pc.eff,
                        _idx: pc.idx,
                        interest: *interest_cents,
                        fees: *fees_cents,
                    });
                }
            }
            ServicingChange::SetAside {
                principal_cents,
                interest_cents,
                ..
            } => {
                if !(0..=MAX_MONETARY_CENTS).contains(principal_cents)
                    || !(0..=MAX_MONETARY_CENTS).contains(interest_cents)
                {
                    return Err("SET_ASIDE amounts must be 0..MAX_MONETARY_CENTS".into());
                }
                if pc.eff <= snapshot {
                    set_aside_events.push(SetAsideEvent {
                        eff: pc.eff,
                        _idx: pc.idx,
                        principal_cents: *principal_cents,
                        interest_cents: *interest_cents,
                    });
                }
            }
            ServicingChange::Modify {
                id,
                first_due_date,
                annual_rate_bps,
                annual_rate_pct,
                payments,
                payment_cents,
                unpaid_interest,
                past_due_bills,
                set_aside_cents,
                ignore_floor,
                ignore_cap,
                ..
            } => {
                let fd = Ymd::parse(first_due_date)
                    .ok_or_else(|| format!("Invalid MODIFY firstDueDate: {}", first_due_date))?;
                if payments.is_none() && payment_cents.is_none() {
                    return Err(format!(
                        "MODIFY '{}' must provide payments, paymentCents, or both",
                        id
                    ));
                }
                if let Some(p) = *payments {
                    if p == 0 || p > max_payments {
                        return Err(format!(
                            "MODIFY '{}' payments {} must be 1..={} for {:?}",
                            id, p, max_payments, input.payment_frequency
                        ));
                    }
                }
                if let Some(pc_c) = *payment_cents {
                    if !(1..=MAX_MONETARY_CENTS).contains(&pc_c) {
                        return Err(format!("MODIFY '{}' paymentCents out of range", id));
                    }
                }
                let sa_val = set_aside_cents.unwrap_or(0);
                if !(0..=MAX_MONETARY_CENTS).contains(&sa_val) {
                    return Err(format!("MODIFY '{}' setAsideCents out of range", id));
                }
                let rate_m_opt = if annual_rate_pct.is_some() || annual_rate_bps.is_some() {
                    Some(clamp_rate_with_flags(
                        input,
                        resolve_rate_millionths(annual_rate_bps.unwrap_or(0), *annual_rate_pct)?,
                        *ignore_floor,
                        *ignore_cap,
                    ))
                } else {
                    None
                };
                if pc.eff <= snapshot {
                    modify_events.push(ModifyEvent {
                        id: id.clone(),
                        eff: pc.eff,
                        _idx: pc.idx,
                        first_due: fd,
                        annual_rate_m: rate_m_opt,
                        payments: *payments,
                        payment_cents: *payment_cents,
                        unpaid_interest: *unpaid_interest,
                        past_due_bills: *past_due_bills,
                        set_aside_cents: sa_val,
                    });
                }
            }
            ServicingChange::Frequency {
                id,
                payment_frequency,
                first_due_date,
                due_day,
                due_days,
                payments,
                payment,
                payment_cents,
                ..
            } => {
                let fd = Ymd::parse(first_due_date)
                    .ok_or_else(|| format!("Invalid FREQUENCY firstDueDate: {}", first_due_date))?;
                if fd <= pc.eff {
                    return Err(format!(
                        "FREQUENCY '{}' firstDueDate {} must be strictly after effectiveDate {}",
                        id, fd, pc.eff
                    ));
                }
                if let Some(dd) = *due_day {
                    if !(1..=31).contains(&dd) {
                        return Err(format!("FREQUENCY '{}' dueDay {} must be 1..=31", id, dd));
                    }
                    if *payment_frequency == PaymentFrequency::Monthly {
                        let exp = dd.min(days_in_month(fd.year, fd.month));
                        if fd.day != exp {
                            return Err(format!(
                                "FREQUENCY '{}' dueDay {} does not match firstDueDate {} (expected day {})",
                                id, dd, fd, exp
                            ));
                        }
                    }
                }
                let norm_dd = match *due_days {
                    Some([a, b]) => {
                        if !(1..=31).contains(&a) || !(1..=31).contains(&b) || a == b {
                            return Err(format!(
                                "FREQUENCY '{}' dueDays [{}, {}] must contain two distinct days in 1..=31",
                                id, a, b
                            ));
                        }
                        Some([a.min(b), a.max(b)])
                    }
                    None => None,
                };
                if let Some(p) = *payments {
                    let fmax = payment_frequency.max_payments();
                    if p == 0 || p > fmax {
                        return Err(format!(
                            "FREQUENCY '{}' payments {} must be 1..={} for {:?}",
                            id, p, fmax, payment_frequency
                        ));
                    }
                }
                if let Some(pc_c) = *payment_cents {
                    if !(1..=MAX_MONETARY_CENTS).contains(&pc_c) {
                        return Err(format!("FREQUENCY '{}' paymentCents out of range", id));
                    }
                }
                if pc.eff <= snapshot {
                    frequency_events.push(FrequencyEvent {
                        id: id.clone(),
                        eff: pc.eff,
                        _idx: pc.idx,
                        payment_frequency: *payment_frequency,
                        first_due: fd,
                        due_day: *due_day,
                        due_days: norm_dd,
                        payments: *payments,
                        payment_rule: *payment,
                        payment_cents: *payment_cents,
                    });
                }
            }
            ServicingChange::Rate { id, first_due_date, payment, .. } => {
                if let Some(s) = first_due_date.as_deref().filter(|s| !s.trim().is_empty()) {
                    let fd = Ymd::parse(s)
                        .ok_or_else(|| format!("Invalid RATE firstDueDate: {}", s))?;
                    if *payment == RateChangePaymentRule::ReduceByInterestSaved {
                        warnings.push(ServicingWarning {
                            code: "FIRST_DUE_DATE_IGNORED".into(),
                            id: Some(id.clone()),
                            date: Some(s.to_string()),
                            message: format!(
                                "RATE '{}' uses REDUCE_BY_INTEREST_SAVED (SCRA), which reduces payments immediately from effectiveDate; firstDueDate {} is ignored.",
                                id, s
                            ),
                        });
                    } else {
                        rate_first_due_by_eff.insert(pc.eff, fd);
                    }
                }
            }
            ServicingChange::AccrualResume { id, .. }
                if pc.eff <= snapshot && !rate_timeline.is_suspended_at(pc.eff.add_days(-1)) =>
            {
                warnings.push(ServicingWarning {
                    code: "ACCRUAL_RESUME_NOT_SUSPENDED".into(),
                    id: Some(id.clone()),
                    date: Some(pc.eff.to_iso()),
                    message: format!(
                        "ACCRUAL_RESUME '{}' on {} had no active accrual suspension before it.",
                        id, pc.eff
                    ),
                });
            }
            _ => {}
        }
    }
    // Same-day partial FORGIVE (forgiveRemaining: false) always precedes settlement FORGIVE (forgiveRemaining: true).
    forgive_events.sort_by_key(|&(eff, idx, _, _, _, f_rem)| (eff, f_rem, idx));

    let mut pay_override_map: HashMap<u32, i64> = HashMap::new();
    for po in &input.payment_overrides {
        if !(0..=MAX_MONETARY_CENTS).contains(&po.payment_cents) {
            return Err(format!(
                "Payment override must be 0..{}",
                MAX_MONETARY_CENTS
            ));
        }
        pay_override_map.insert(po.period, po.payment_cents);
    }

    let mut due_override_map: HashMap<u32, Ymd> = HashMap::new();
    for dov in &input.due_date_overrides {
        let d = Ymd::parse(&dov.due_date)
            .ok_or_else(|| format!("Invalid dueDate override for period {}", dov.period))?;
        due_override_map.insert(dov.period, d);
    }

    let mut skipped_set: HashSet<u32> = input.skipped_periods.iter().copied().collect();
    let mut skip_interest_rule_by_period: HashMap<u32, SkipInterestRule> = HashMap::new();

    // Determine canonical due day (Monthly) and due-day pair (SemiMonthly) (#85, #91)
    let orig_monthly_due_day = input
        .due_day
        .or_else(|| first_due_ymd.map(|d| d.day))
        .unwrap_or(start.day);
    let mut active_sm_pair = opening_parsed
        .as_ref()
        .and_then(|po| po.due_days)
        .or(normalized_input_due_days)
        .unwrap_or_else(|| {
            PaymentFrequency::default_semi_monthly_pair(
                first_due_ymd.map(|d| d.day).unwrap_or(start.day),
            )
        });
    let orig_sm_pair = normalized_input_due_days.unwrap_or_else(|| {
        PaymentFrequency::default_semi_monthly_pair(
            first_due_ymd.map(|d| d.day).unwrap_or(start.day),
        )
    });

    // Pre-build initial origination due-date schedule (before dated `changes` so TILA disclosure stays true to origination!)
    let mut orig_due_dates: Vec<Ymd> = Vec::with_capacity(total_terms as usize);
    let mut prev_orig_due = start;
    for period in 1..=total_terms {
        let generated_due = if let Some(fd) = first_due_ymd {
            if period == 1 {
                if input.payment_frequency == PaymentFrequency::SemiMonthly
                    && normalized_input_due_days.is_some()
                {
                    PaymentFrequency::next_semi_monthly_on_pair(fd, orig_sm_pair, true)
                } else {
                    fd
                }
            } else {
                match input.payment_frequency {
                    PaymentFrequency::Monthly => {
                        fd.add_months((period - 1) as i32, Some(orig_monthly_due_day))
                    }
                    PaymentFrequency::SemiMonthly => {
                        PaymentFrequency::next_semi_monthly_on_pair(prev_orig_due, orig_sm_pair, false)
                    }
                    PaymentFrequency::BiWeekly => fd.add_days((period - 1) as i64 * 14),
                    PaymentFrequency::Weekly => fd.add_days((period - 1) as i64 * 7),
                }
            }
        } else if input.payment_frequency == PaymentFrequency::SemiMonthly
            && normalized_input_due_days.is_some()
        {
            PaymentFrequency::next_semi_monthly_on_pair(prev_orig_due, orig_sm_pair, false)
        } else if input.payment_frequency == PaymentFrequency::Monthly && input.due_day.is_some() {
            start.add_months(period as i32, Some(orig_monthly_due_day))
        } else {
            input.payment_frequency.due_date_for_period(start, period)
        };
        let due = if opening_parsed.is_none() {
            due_override_map
                .get(&period)
                .copied()
                .unwrap_or(generated_due)
        } else {
            generated_due
        };
        if due <= prev_orig_due {
            return Err(format!(
                "Bill #{} dueDate {} must be strictly after previous period end {}",
                period, due, prev_orig_due
            ));
        }
        orig_due_dates.push(due);
        prev_orig_due = due;
    }

    let ppy_u32 = input.payment_frequency.periods_per_year_u32();
    // Issue #87: 30/360 Feb-EOM anchor applies ONLY to Monthly and SemiMonthly (never Weekly / BiWeekly)
    let use_anchor_for_conv = matches!(
        input.payment_frequency,
        PaymentFrequency::Monthly | PaymentFrequency::SemiMonthly
    ) || input.convention == DayCountConvention::ActualActualIcma;
    let first_due_anchor_day = if let Some(po) = &opening_parsed {
        po.op
            .current_period_anchor_day
            .or(po.op.due_day)
            .or_else(|| po.next_due.map(|d| d.day))
            .unwrap_or(orig_monthly_due_day)
    } else {
        orig_monthly_due_day
    };
    let first_due_anchor_day =
        input.payment_frequency.month_end_due_day(input.convention, first_due_anchor_day, active_sm_pair);
    let orig_anchor_opt = if input.convention == DayCountConvention::Thirty360Us {
        let clamp_31 = if use_anchor_for_conv {
            match opening_parsed.as_ref() {
                None => us30_period_clamps_31st(start, orig_due_dates.first().copied(), first_due_anchor_day),
                Some(po) => match po.current_period_start {
                    Some(ps) => us30_period_clamps_31st(ps, po.next_due, first_due_anchor_day),
                    None => first_due_anchor_day >= 30,
                },
            }
        } else {
            first_due_anchor_day >= 30
        };
        Some(encode_us30_anchor(
            if use_anchor_for_conv { first_due_anchor_day } else { 0 },
            clamp_31,
        ))
    } else if use_anchor_for_conv {
        Some(first_due_anchor_day)
    } else {
        None
    };

    // Active interest-only period count (honoring opening.interestOnlyPeriodsLeft, #81)
    let active_io_periods = if let Some(po) = &opening_parsed {
        po.op.interest_only_periods_left.unwrap_or(0)
    } else {
        input.interest_only_periods
    };

    // Solve origination regular payment (#24, #81, #82, #91):
    // 1. Honor explicit `contractPaymentCents` if provided.
    // 2. Otherwise for non-MOB loans with actual-day conventions, weekly/biweekly 30/360,
    //    explicit firstDueDate, or dueDateOverrides, solve exact level payment over real due dates
    //    (starting at the last IO due date when interestOnlyPeriods > 0, #82!).
    // 3. For equal-period schedules, use standard level payment formula.
    let amortizing_terms = if let Some(po) = &opening_parsed {
        if let Some(io_l) = po.op.interest_only_periods_left {
            if io_l > 0 && po.op.payments_left > io_l {
                (po.op.payments_left - io_l).max(1)
            } else {
                (total_terms - input.interest_only_periods).max(1)
            }
        } else {
            (total_terms - input.interest_only_periods).max(1)
        }
    } else {
        (total_terms - input.interest_only_periods).max(1)
    };
    let calc_pmt_equal = |bal: i64, rate_m: i64, terms: u32| -> i64 {
        let amort_p = (bal - balloon_cents).max(0);
        let base_pmt = periodic_level_payment_cents_exact(amort_p, rate_m, terms, input.payment_frequency);
        let balloon_int = if balloon_cents > 0 && rate_m > 0 {
            ((balloon_cents as f64) * (rate_m as f64) / 1_000_000.0 / input.payment_frequency.periods_per_year())
                .round() as i64
        } else {
            0
        };
        base_pmt + balloon_int
    };
    let use_real_dates_solver = input.billing_model != BillingModel::MonthlyOnBalance
        && (matches!(
            input.convention,
            DayCountConvention::Actual365
                | DayCountConvention::Actual360
                | DayCountConvention::ActualActual
                | DayCountConvention::ThirtyActual
        ) || matches!(
            input.payment_frequency,
            PaymentFrequency::Weekly | PaymentFrequency::BiWeekly
        ) || first_due_ymd.is_some()
          || !due_override_map.is_empty());

    let initial_pmt = if let Some(cp) = input.contract_payment_cents {
        cp
    } else if let Some(rp) = opening_parsed
        .as_ref()
        .and_then(|po| po.op.regular_payment_cents)
        .filter(|&v| v > 0)
    {
        rp
    } else if use_real_dates_solver && skipped_set.is_empty() && opening_parsed.is_none() {
        let io_n = input.interest_only_periods as usize;
        let amort_start = if io_n > 0 {
            orig_due_dates[io_n - 1]
        } else {
            start
        };
        let amort_dates = &orig_due_dates[io_n..];
        solve_level_payment_on_dates(
            input.principal_cents,
            base_rate_m,
            amort_start,
            amort_dates,
            input.convention,
            orig_anchor_opt,
            ppy_u32,
            balloon_cents,
        )
    } else if let Some(po) = &opening_parsed {
        if po.op.interest_only_periods_left.is_some_and(|io_l| io_l > 0) && po.op.payments_left > active_io_periods {
            calc_pmt_equal(po.op.principal_cents, effective_base_rate_m, amortizing_terms)
        } else {
            calc_pmt_equal(input.principal_cents, base_rate_m, amortizing_terms)
        }
    } else {
        calc_pmt_equal(input.principal_cents, base_rate_m, amortizing_terms)
    };

    // Issue #139 & #145 Missing #1: classify per-term fees for TILA finance-charge inclusion.
    let assumed_fc_count = input
        .per_term_fees
        .iter()
        .filter(|f| f.fee_cents > 0 && f.finance_charge.is_none() && !is_late_per_term_fee(f))
        .count();
    if assumed_fc_count > 0 {
        warnings.push(ServicingWarning {
            code: "PER_TERM_FEE_FINANCE_CHARGE_ASSUMED".into(),
            id: None,
            date: None,
            message: format!(
                "{} perTermFees item(s) omit financeCharge; non-late per-term fees are included as finance charges in TILA disclosure (12 CFR § 1026.4(b)). Set financeCharge explicitly to suppress this warning.",
                assumed_fc_count
            ),
        });
    }

    // Build TILA disclosure strictly from origination terms (12 CFR § 1026.17(b) / #3 / #24 / #27 / #79 / #90 / #139 / #143)
    // Skip computing TILA when `include` omits `TILA` and `MARKDOWN_EXPLANATION` (#90)!
    let need_tila = wants_section(ServicingReportSection::Tila)
        || wants_section(ServicingReportSection::Markdown);
    let tila = if need_tila {
        // Collect planned future advances disclosed at consummation (#145 Missing #6).
        let mut planned_advs: Vec<(Ymd, i64)> = Vec::new();
        for bm in &input.balance_modifications {
            if !bm.planned_at_origination || !event_known_on(&bm.entered_date, as_known_on)? {
                continue;
            }
            if bm.amount_cents <= 0 {
                continue;
            }
            let d = Ymd::parse(&bm.effective_date)
                .ok_or_else(|| format!("Invalid planned advance date: {}", bm.effective_date))?;
            if d < start {
                return Err(format!(
                    "Planned advance date {} precedes loan startDate {}",
                    d, start
                ));
            }
            planned_advs.push((d, bm.amount_cents));
        }
        planned_advs.sort_by_key(|&(d, _)| d);
        // Collect planned payment overrides & step-rate overrides disclosed at origination (#211 Small #4).
        let mut planned_pay_overrides: HashMap<u32, i64> = HashMap::new();
        for po in &input.payment_overrides {
            if po.planned_at_origination {
                if !(0..=MAX_MONETARY_CENTS).contains(&po.payment_cents) {
                    return Err(format!("Payment override must be 0..{}", MAX_MONETARY_CENTS));
                }
                planned_pay_overrides.insert(po.period, po.payment_cents);
            }
        }
        let mut planned_rate_overrides_m: Vec<(Ymd, i64)> = Vec::new();
        for ro in &input.rate_overrides {
            if !ro.planned_at_origination || !event_known_on(&ro.entered_date, as_known_on)? {
                continue;
            }
            let d = Ymd::parse(&ro.effective_date)
                .ok_or_else(|| format!("Invalid rate override date: {}", ro.effective_date))?;
            let raw_m = resolve_rate_millionths(ro.annual_rate_bps, ro.annual_rate_pct)?;
            let rm = clamp_rate_with_flags(input, raw_m, ro.ignore_floor, ro.ignore_cap);
            planned_rate_overrides_m.push((d, rm));
        }
        planned_rate_overrides_m.sort_by_key(|&(d, _)| d);
        let mut deduped_planned_rates: Vec<(Ymd, i64)> = Vec::with_capacity(planned_rate_overrides_m.len());
        for (d, r) in planned_rate_overrides_m {
            if let Some(last) = deduped_planned_rates.last_mut().filter(|(ld, _)| *ld == d) {
                last.1 = r;
            } else {
                deduped_planned_rates.push((d, r));
            }
        }
        let planned_rate_overrides_m = deduped_planned_rates;
        let tila_base_rate_m = planned_rate_overrides_m
            .iter()
            .rev()
            .find(|&&(rd, _)| rd <= start)
            .map(|&(_, r)| r)
            .unwrap_or(base_rate_m);
        let mut cur_tila_rate_m = tila_base_rate_m;
        let mut adv_idx = 0usize;
        let mut tila_pmt = if cur_tila_rate_m != base_rate_m && input.contract_payment_cents.is_none() {
            if use_real_dates_solver {
                solve_level_payment_on_dates(
                    input.principal_cents,
                    cur_tila_rate_m,
                    start,
                    &orig_due_dates,
                    input.convention,
                    orig_anchor_opt,
                    ppy_u32,
                    balloon_cents,
                )
            } else {
                calc_pmt_equal(input.principal_cents, cur_tila_rate_m, orig_due_dates.len() as u32)
            }
        } else {
            initial_pmt
        };
        let mut pending_tila_adv_recalc = false;
        let mut tila_rows: Vec<TilaPaymentRow> = Vec::with_capacity(orig_due_dates.len());
        let mut orig_bal = input.principal_cents;
        let mut orig_deferred = 0i64;
        let mut orig_prev = start;
        // Fees the contract charges with the bills: explicit `financeCharge`, else non-late `perTermFees` (12 CFR § 1026.4).
        let contract_fees: Vec<&ServicingFeeItem> = input
            .per_term_fees
            .iter()
            .filter(|f| f.finance_charge.unwrap_or_else(|| !is_late_per_term_fee(f)))
            .collect();
        let tila_buckets: Vec<&str> = if input.allocation_strategy == AllocationStrategy::CustomOrder
            && ["FEES", "INTEREST", "PRINCIPAL"]
                .iter()
                .all(|req| input.custom_waterfall.iter().any(|w| w == req))
        {
            input.custom_waterfall.iter().map(String::as_str).collect()
        } else {
            vec!["FEES", "INTEREST", "PRINCIPAL"]
        };
        let mut paid_bal = input.principal_cents;
        let mut int_owed = 0i64;
        let mut fee_owed = 0i64;
        for (idx, &due) in orig_due_dates.iter().enumerate() {
            let period = (idx + 1) as u32;
            let is_io = period <= input.interest_only_periods;
            // Issue #79 & #143: In MONTHLY_ON_BALANCE, TILA uses the exact same 1/ppy & `is_whole_period` rule as the bills!
            // Issue #211 Small #4: Honor `plannedAtOrigination` rateOverrides when present (bit-identical when empty).
            if !planned_rate_overrides_m.is_empty() && !is_io {
                let new_tila_rate_m = planned_rate_overrides_m
                    .iter()
                    .rev()
                    .find(|&&(rd, _)| rd <= orig_prev)
                    .map(|&(_, r)| r)
                    .unwrap_or(tila_base_rate_m);
                if new_tila_rate_m != cur_tila_rate_m {
                    if input.contract_payment_cents.is_none() && orig_bal > 0 && idx < orig_due_dates.len() {
                        let rem_dates = &orig_due_dates[idx..];
                        tila_pmt = if use_real_dates_solver {
                            solve_level_payment_on_dates(
                                orig_bal,
                                new_tila_rate_m,
                                orig_prev,
                                rem_dates,
                                input.convention,
                                orig_anchor_opt,
                                ppy_u32,
                                balloon_cents,
                            )
                        } else {
                            calc_pmt_equal(orig_bal, new_tila_rate_m, rem_dates.len() as u32)
                        };
                    }
                    cur_tila_rate_m = new_tila_rate_m;
                }
            }
            let p_orig_prev = orig_prev;
            let p_due = due;
            let interest_on_seg = |bal: i64, from_d: Ymd, to_d: Ymd| -> Result<i64, String> {
                if input.billing_model == BillingModel::MonthlyOnBalance {
                    let is_sub_seg = from_d != p_orig_prev || to_d != p_due;
                    let is_whole_std = input.payment_frequency.is_whole_period(
                        p_orig_prev,
                        p_due,
                        orig_monthly_due_day,
                        orig_sm_pair,
                    );
                    let has_planned_mid_rate = input.partial_months.period_length_is_by_days()
                        && planned_rate_overrides_m.iter().any(|&(rd, _)| rd > from_d && rd < to_d);
                    let seg_rate_m = if planned_rate_overrides_m.is_empty() {
                        base_rate_m
                    } else {
                        planned_rate_overrides_m
                            .iter()
                            .rev()
                            .find(|&&(rd, _)| rd <= if input.partial_months.period_length_is_by_days() { from_d } else { p_orig_prev })
                            .map(|&(_, r)| r)
                            .unwrap_or(tila_base_rate_m)
                    };
                    if is_sub_seg || has_planned_mid_rate || (input.partial_months.period_length_is_by_days() && !is_whole_std) {
                        let wps = mob_whole_period_share_at(
                            p_orig_prev,
                            p_due,
                            p_orig_prev,
                            p_due,
                            input.payment_frequency,
                            orig_monthly_due_day,
                            orig_sm_pair,
                            false,
                            false,
                        );
                        let (eff_base_m, eff_rates_slice): (i64, &[(Ymd, i64)]) =
                            if input.partial_months.period_length_is_by_days() {
                                (tila_base_rate_m, &planned_rate_overrides_m)
                            } else {
                                (seg_rate_m, &[])
                            };
                        mob_accrue_across_rates_and_anchors(
                            bal,
                            from_d,
                            to_d,
                            eff_base_m,
                            eff_rates_slice,
                            input.convention,
                            input.rounding_mode,
                            orig_anchor_opt,
                            &[],
                            ppy_u32,
                            wps,
                            None,
                            None,
                        )
                        .map(|(v, _)| v)
                    } else {
                        let num = (bal as i128)
                            .checked_mul(seg_rate_m as i128)
                            .ok_or_else(|| "TILA MOB interest overflow".to_string())?;
                        let den = (ppy_u32 as i128) * 1_000_000i128;
                        i128_to_i64_checked(round_rational(num, den, input.rounding_mode), "tilaMobInt")
                    }
                } else if planned_rate_overrides_m.is_empty() {
                    try_interest_cents_exact(
                        bal,
                        base_rate_m,
                        from_d,
                        to_d,
                        input.convention,
                        input.rounding_mode,
                        orig_anchor_opt,
                        ppy_u32,
                    )
                } else {
                    accrue_across_rates_exact(
                        bal,
                        from_d,
                        to_d,
                        tila_base_rate_m,
                        &planned_rate_overrides_m,
                        input.convention,
                        input.rounding_mode,
                        orig_anchor_opt,
                        ppy_u32,
                        None,
                        None,
                    )
                    .map(|(v, _)| v)
                }
            };
            let mut period_advs: Vec<(Ymd, i64)> = Vec::new();
            while adv_idx < planned_advs.len()
                && (planned_advs[adv_idx].0 < due
                    || (idx + 1 == orig_due_dates.len() && planned_advs[adv_idx].0 == due))
            {
                period_advs.push(planned_advs[adv_idx]);
                adv_idx += 1;
            }
            let interest_with_advs = |start_bal: i64| -> Result<i64, String> {
                if period_advs.is_empty() {
                    return interest_on_seg(start_bal, orig_prev, due);
                }
                if input.billing_model == BillingModel::MonthlyOnBalance
                    && !input.partial_months.extra_principal_is_by_days()
                {
                    let adv_sum: i64 = period_advs.iter().map(|&(_, a)| a).sum();
                    return interest_on_seg(checked_add_i64(start_bal, adv_sum, "tilaBal")?, orig_prev, due);
                }
                let mut cur_b = start_bal;
                let mut cur_d = orig_prev;
                let mut acc = 0i64;
                for &(ad, aa) in &period_advs {
                    if ad > cur_d && cur_b > 0 {
                        acc = checked_add_i64(acc, interest_on_seg(cur_b, cur_d, ad)?, "tilaAdvInt")?;
                        cur_d = ad;
                    }
                    cur_b = checked_add_i64(cur_b, aa, "tilaBal")?;
                }
                if due > cur_d && cur_b > 0 {
                    acc = checked_add_i64(acc, interest_on_seg(cur_b, cur_d, due)?, "tilaAdvInt")?;
                }
                Ok(acc)
            };
            let orig_bal_before_adv = orig_bal;
            let paid_bal_before_adv = paid_bal;
            let adv_sum: i64 = period_advs.iter().map(|&(_, a)| a).sum();
            if adv_sum > 0 {
                orig_bal = checked_add_i64(orig_bal, adv_sum, "tilaOrigBal")?;
                paid_bal = checked_add_i64(paid_bal, adv_sum, "tilaPaidBal")?;
                if input.contract_payment_cents.is_none() {
                    pending_tila_adv_recalc = true;
                }
            }
            if pending_tila_adv_recalc && adv_sum == 0 && !is_io && period < total_terms {
                let rem_dates = &orig_due_dates[idx..];
                tila_pmt = if use_real_dates_solver {
                    solve_level_payment_on_dates(
                        orig_bal,
                        cur_tila_rate_m,
                        orig_prev,
                        rem_dates,
                        input.convention,
                        orig_anchor_opt,
                        ppy_u32,
                        balloon_cents,
                    )
                } else {
                    calc_pmt_equal(orig_bal, cur_tila_rate_m, rem_dates.len() as u32)
                };
                pending_tila_adv_recalc = false;
            }
            let p_int = interest_with_advs(orig_bal_before_adv)?;
            let total_int = checked_add_i64(p_int, orig_deferred, "tilaInterestCents")?;
            let (int_c, prin_c) = if period == total_terms {
                orig_deferred = 0;
                (total_int, orig_bal)
            } else if is_io {
                orig_deferred = 0;
                (total_int, 0)
            } else {
                // Issue #23: never disclose a regular bill above the contract/solved level payment
                // Issue #211 Small #4: honor `plannedAtOrigination` paymentOverrides.
                let target_pmt = planned_pay_overrides.get(&period).copied().unwrap_or(tila_pmt).max(0);
                let ib = total_int.min(target_pmt);
                orig_deferred = total_int - ib;
                let max_non_balloon = (orig_bal - balloon_cents).max(0);
                (ib, (target_pmt - ib).min(max_non_balloon))
            };
            let bill_c = checked_add_i64(int_c, prin_c, "tilaPaymentCents")?;
            let row = if contract_fees.is_empty() {
                (bill_c, prin_c, int_c, 0, orig_bal - prin_c)
            } else {
                let mut fee_c = 0i64;
                for f in contract_fees.iter().filter(|f| f.period == period) {
                    if !(0..=MAX_MONETARY_CENTS).contains(&f.fee_cents) {
                        return Err(format!("Per-term fee must be 0..{}", MAX_MONETARY_CENTS));
                    }
                    fee_c = checked_add_i64(fee_c, f.fee_cents, "tilaFeesCents")?;
                }
                fee_owed = checked_add_i64(fee_owed, fee_c, "tilaFeesCents")?;
                // AMORTIZED charges the scheduled interest; DSI/MOB charge interest on the balance really owed.
                let accrued = if input.billing_model == BillingModel::Amortized {
                    p_int
                } else {
                    interest_with_advs(paid_bal_before_adv)?
                };
                int_owed = checked_add_i64(int_owed, accrued, "tilaInterestCents")?;
                let owed = checked_add_i64(
                    checked_add_i64(fee_owed, int_owed, "tilaOwedCents")?,
                    paid_bal,
                    "tilaOwedCents",
                )?;
                let asked = if period == total_terms {
                    owed
                } else if input.fees_count_toward_delinquency {
                    checked_add_i64(bill_c, fee_c, "tilaPaymentCents")?.min(owed)
                } else {
                    bill_c.min(owed)
                };
                let mut rem = asked;
                let (mut fee_paid, mut int_paid, mut prin_paid) = (0i64, 0i64, 0i64);
                for &bucket in &tila_buckets {
                    match bucket {
                        "FEES" => {
                            let take = fee_owed.min(rem);
                            fee_owed -= take;
                            fee_paid += take;
                            rem -= take;
                        }
                        "INTEREST" => {
                            let take = int_owed.min(rem);
                            int_owed -= take;
                            int_paid += take;
                            rem -= take;
                        }
                        "PRINCIPAL" => {
                            let take = paid_bal.min(rem);
                            paid_bal -= take;
                            prin_paid += take;
                            rem -= take;
                        }
                        _ => {}
                    }
                }
                (asked, prin_paid, int_paid, fee_paid, paid_bal)
            };
            orig_bal = (orig_bal - prin_c).max(0);
            tila_rows.push(TilaPaymentRow {
                payment_number: period,
                payment_date: due.to_iso(),
                payment_amount_cents: row.0,
                principal_cents: row.1,
                interest_cents: row.2,
                fees_cents: row.3,
                balance_cents: row.4.max(0),
            });
            orig_prev = due;
        }
        generate_tila_disclosure_dated_multi_advance(
            start,
            input.principal_cents,
            input.origination_fee_cents,
            &planned_advs,
            tila_rows,
            input.payment_frequency.periods_per_year(),
        )?
    } else {
        TilaDisclosure::default()
    };

    // Build active servicing due-date schedule (applying onboarding #35/#81/#85 and dated `changes` #34/#85/#86/#91/#102)
    let mut active_due_dates: Vec<Ymd> = Vec::new();
    let mut active_change_ids: Vec<Vec<String>> = Vec::new();
    let mut period_anchor_days: Vec<u8> = Vec::new();
    let mut schedule_start = start;
    let mut initial_balance = input.principal_cents;
    let mut bill_build_start_balance = input.principal_cents;
    let mut opening_unpaid_interest = 0i64;
    let mut opening_next_bill_int = 0i64;
    let mut opening_at_end_int = 0i64;
    let mut opening_deferred_int = 0i64;
    let mut opening_unpaid_fees = 0i64;
    let mut opening_set_aside_cents = 0i64;
    let mut onboarding_unpaid_count = 0usize;
    let mut opening_charged_through: Option<Ymd> = None;
    let mut opening_paid_ahead_cents = 0i64;
    let mut opening_exact_carry: Option<DsiExactCarry> = None;
    let mut post_last_bill_anchor: u8;
    let mut overridden_bill_dates_init: HashSet<Ymd> = HashSet::new();

    if let Some(po) = &opening_parsed {
        let op_as_of = po.as_of;
        let op = po.op;
        schedule_start = op_as_of;
        initial_balance = op.principal_cents;
        // The bills after the past-due ones are scheduled from the balance those would have left (#130).
        let mut past_due_principal = 0i64;
        for b in &op.unpaid_bills {
            let rp = match (b.remaining_principal_cents, b.remaining_interest_cents) {
                (Some(rp), _) => rp,
                (None, Some(ri)) => (b.remaining_cents - ri).max(0),
                (None, None) => b.remaining_cents,
            };
            past_due_principal = checked_add_i64(past_due_principal, rp, "openingPastDuePrincipal")?;
        }
        bill_build_start_balance =
            op.scheduled_principal_cents.unwrap_or((op.principal_cents - past_due_principal).max(0));
        opening_unpaid_interest = op.unpaid_interest_cents;
        opening_next_bill_int = op.next_bill_deferred_interest_cents;
        opening_at_end_int = op.at_end_deferred_interest_cents;
        if input.billing_model == BillingModel::Amortized
            && op.payments_left > 0
            && op.unpaid_interest_cents > 0
        {
            opening_deferred_int = op.unpaid_interest_cents;
            opening_unpaid_interest = 0;
        }
        // #186: An agreement before the first bill replaces the bills that would have asked for
        // waiting interest: fold it into `opening_deferred_int` from the start so the agreement
        // carries it over once (events are already filtered by `eff <= snapshot`).
        if input.billing_model == BillingModel::Amortized
            && op.payments_left > 0
            && po.next_due.is_some_and(|first| {
                modify_events.iter().any(|m| m.eff < first)
                    || frequency_events.iter().any(|f| f.eff < first)
            })
        {
            for waiting in [&mut opening_next_bill_int, &mut opening_at_end_int] {
                opening_deferred_int = checked_add_i64(
                    opening_deferred_int,
                    std::mem::take(waiting),
                    "openingWaitingInt",
                )?;
            }
        }
        if let Some(ai) = op.added_interest_cents.filter(|&v| v > 0) {
            opening_unpaid_interest = checked_add_i64(
                opening_unpaid_interest,
                ai,
                "openingAddedInterestCents",
            )?;
        }
        opening_unpaid_fees = op.unpaid_fees_cents;
        opening_set_aside_cents = op.set_aside_cents;
        opening_charged_through = po.charged_through;
        opening_paid_ahead_cents = op.paid_ahead_cents;
        opening_exact_carry = po.exact_carry;
        onboarding_unpaid_count = po.unpaid_bills.len();
        let subsequent_due_day = op
            .due_day
            .or(input.due_day)
            .or_else(|| po.next_due.map(|d| d.day))
            .unwrap_or(start.day);
        if input.payment_frequency == PaymentFrequency::SemiMonthly && po.due_days.is_none() && normalized_input_due_days.is_none() {
            if let Some(nd) = po.next_due {
                active_sm_pair = PaymentFrequency::default_semi_monthly_pair(subsequent_due_day.max(nd.day));
            }
        }
        let month_end_due_day =
            |day: u8| input.payment_frequency.month_end_due_day(input.convention, day, active_sm_pair);
        let first_period_anchor = month_end_due_day(op.current_period_anchor_day.unwrap_or(subsequent_due_day));
        post_last_bill_anchor = month_end_due_day(subsequent_due_day);
        for &(ub_due, _, _, _) in &po.unpaid_bills {
            active_due_dates.push(ub_due);
            active_change_ids.push(Vec::new());
            period_anchor_days.push(ub_due.day);
        }
        if let Some(op_next_due) = po.next_due {
            let mut cur_anc = month_end_due_day(subsequent_due_day);
            let mut prev_post_due = op_as_of;
            // Support both post-opening-indexed `dueDateOverrides` (1..=paymentsLeft, #52)
            // and origination-indexed `dueDateOverrides` passed alongside `opening` (e.g. A13).
            let has_pre_opening_due_ov = due_override_map.values().any(|&d| d < op_as_of);
            let orig_post_due_ovs: Vec<Ymd> = if has_pre_opening_due_ov {
                let mut pairs: Vec<(u32, Ymd)> = due_override_map
                    .iter()
                    .filter(|(_, &d)| d >= op_as_of)
                    .map(|(&p, &d)| (p, d))
                    .collect();
                pairs.sort_by_key(|(p, _)| *p);
                pairs.into_iter().map(|(_, d)| d).collect()
            } else {
                Vec::new()
            };
            let mut running_sm_prev = op_next_due;
            for k in 0..op.payments_left {
                let pno = k + 1;
                let default_d = if k == 0 {
                    op_next_due
                } else if input.payment_frequency == PaymentFrequency::Monthly {
                    op_next_due.add_months(k as i32, Some(subsequent_due_day))
                } else if input.payment_frequency == PaymentFrequency::SemiMonthly {
                    PaymentFrequency::next_semi_monthly_on_pair(running_sm_prev, active_sm_pair, false)
                } else {
                    input.payment_frequency.due_date_for_period(op_next_due, k)
                };
                let ov_opt = if has_pre_opening_due_ov {
                    orig_post_due_ovs.get(k as usize).copied()
                } else {
                    due_override_map.get(&pno).copied()
                };
                let (d, this_anc) = if let Some(ov) = ov_opt {
                    if ov < prev_post_due {
                        return Err(format!(
                            "Bill #{} dueDate {} precedes previous period end {}",
                            pno, ov, prev_post_due
                        ));
                    }
                    let old_a = if k == 0 { first_period_anchor } else { cur_anc };
                    overridden_bill_dates_init.insert(ov);
                    cur_anc = month_end_due_day(ov.day);
                    (ov, old_a)
                } else {
                    cur_anc = month_end_due_day(subsequent_due_day);
                    let a = if k == 0 { first_period_anchor } else { cur_anc };
                    (default_d, a)
                };
                prev_post_due = d;
                running_sm_prev = d;
                active_due_dates.push(d);
                active_change_ids.push(Vec::new());
                period_anchor_days.push(this_anc);
            }
        }
    } else {
        let mut cur_anc = first_due_anchor_day;
        for (idx, &d) in orig_due_dates.iter().enumerate() {
            let pno = (idx + 1) as u32;
            let this_anc = if let Some(&ov) = due_override_map.get(&pno) {
                let prev_a = cur_anc;
                overridden_bill_dates_init.insert(ov);
                cur_anc = input.payment_frequency.month_end_due_day(input.convention, ov.day, active_sm_pair);
                prev_a
            } else {
                cur_anc = first_due_anchor_day;
                first_due_anchor_day
            };
            active_due_dates.push(d);
            active_change_ids.push(Vec::new());
            period_anchor_days.push(this_anc);
        }
        post_last_bill_anchor = first_due_anchor_day;
    }
    let mut period_sm_pairs: Vec<[u8; 2]> = vec![active_sm_pair; active_due_dates.len()];

    // Re-solve initial_pmt for mid-life IO handoffs on real dates when no contractPaymentCents (#81, #82)
    let initial_pmt = if input.contract_payment_cents.is_none()
        && opening_parsed.is_some()
        && opening_parsed.as_ref().is_none_or(|po| po.op.regular_payment_cents.is_none())
        && active_io_periods > 0
        && use_real_dates_solver
        && active_due_dates.len() > onboarding_unpaid_count + active_io_periods as usize
    {
        let io_end_idx = onboarding_unpaid_count + active_io_periods as usize - 1;
        let amort_start = active_due_dates[io_end_idx];
        let amort_dates = &active_due_dates[io_end_idx + 1..];
        solve_level_payment_on_dates(
            initial_balance,
            effective_base_rate_m,
            amort_start,
            amort_dates,
            input.convention,
            orig_anchor_opt,
            ppy_u32,
            balloon_cents,
        )
    } else {
        initial_pmt
    };

    // Track when each appended bill was added and when each skip was agreed (#105)
    let mut added_on: Vec<Ymd> = Vec::new();
    let mut skip_agreed_on: HashMap<u32, Ymd> = HashMap::new();
    // Apply structural dated changes (`SKIP`, `DUE_DATE`, `TERM`, `PAYMENT`) that never alter bills due before `effectiveDate` (#34, #85, #86, #98, #102)
    let mut dated_payment_changes: Vec<(String, Ymd, Ymd, Option<Ymd>, i64)> = Vec::new();
    let mut term_recalc_after: Vec<(Ymd, TermChangePaymentRule, String, Option<Ymd>)> = Vec::new();
    let mut applied_due_date_changes = 0usize;
    let mut applied_term_changes = 0usize;
    let mut applied_rate_changes = 0usize;
    let mut applied_payment_changes = 0usize;
    let mut dropped_skip_indices: HashSet<usize> = HashSet::new();
    // #191: What is agreed after a new agreement (`MODIFY`, `FREQUENCY`) applies to the schedule
    // that agreement writes, via `apply_later_changes`.
    let agreement_days: Vec<Ymd> = {
        let mut days: Vec<Ymd> = parsed_changes
            .iter()
            .filter(|c| {
                c.eff <= snapshot
                    && matches!(c.change, ServicingChange::Modify { .. } | ServicingChange::Frequency { .. })
            })
            .map(|c| c.eff)
            .collect();
        days.dedup();
        days
    };
    let after_agreement = |d: Ymd| agreement_days.first().is_some_and(|&a| d > a);
    let mut later_changes: Vec<(Ymd, &ServicingChange)> = Vec::new();
    // #194: The due dates before each change so an advance works out its payment with the dates known on its day.
    let mut due_dates_before: Vec<(Ymd, Vec<Ymd>)> = Vec::new();

    for pc in &parsed_changes {
        if pc.eff > snapshot {
            continue;
        }
        if input.contract_payment_cents.is_none() && !input.balance_modifications.is_empty() {
            due_dates_before.push((pc.eff, active_due_dates.clone()));
        }
        let is_later = after_agreement(pc.eff);
        match pc.change {
            ServicingChange::Skip {
                id,
                due_date,
                interest,
                extend_term,
                ..
            } => {
                let target_due = Ymd::parse(due_date)
                    .ok_or_else(|| format!("Invalid SKIP dueDate: {}", due_date))?;
                let pos = match active_due_dates.iter().position(|&d| d == target_due) {
                    Some(p) => p,
                    None if is_later => 0,
                    None => return Err(not_a_due_date("SKIP", id, target_due, &active_due_dates)),
                };
                if target_due < pc.eff {
                    warnings.push(ServicingWarning {
                        code: "CHANGE_AFTER_DUE_DATE".into(),
                        id: Some(id.clone()),
                        date: Some(pc.eff.to_iso()),
                        message: format!(
                            "SKIP '{}' has effectiveDate {} after dueDate {} and was not applied. To apply a retroactive agreement, set effectiveDate to '{}' and enteredDate to '{}'.",
                            id, pc.eff, target_due, target_due, pc.eff
                        ),
                    });
                    continue;
                }
                // Issue #110: Check whether the target bill itself was actually paid in full before `pc.eff`
                // by running a lightweight Bills-only probe up to the day before `pc.eff` (without this skip
                // or any later/dropped change).
                let was_pending = opening_parsed.as_ref().is_some_and(|po| {
                    pc.eff <= po.as_of
                        && po
                            .op
                            .pending_changes
                            .iter()
                            .any(|c| matches!(c, ServicingChange::Skip { .. }) && c.id() == id.as_str())
                });
                let mut has_prior_payment = opening_paid_ahead_cents > 0 && !was_pending;
                if !has_prior_payment {
                    for dep in &input.deposits {
                        if !event_known_on(&dep.entered_date, as_known_on)? {
                            continue;
                        }
                        let Ok(dep_eff) = Ymd::parse(&dep.effective_date).ok_or(()) else {
                            continue;
                        };
                        if dep.active
                            && !dep.is_adhoc_refund
                            && dep.amount_cents > 0
                            && dep_eff < pc.eff
                            && !deposit_returned_as_of(dep, snapshot, as_known_on)?
                        {
                            has_prior_payment = true;
                            break;
                        }
                    }
                }
                let already_paid = if has_prior_payment {
                    let probe_snap = if pc.eff > schedule_start {
                        pc.eff.add_days(-1)
                    } else {
                        schedule_start
                    };
                    let mut probe = input.clone();
                    probe.snapshot_date = probe_snap.to_iso();
                    probe.include = Some(vec![ServicingReportSection::Bills]);
                    if probe.late_fee_rule.as_ref().is_some_and(|r| !r.apply_to_loan) {
                        probe.late_fee_rule = None;
                    }
                    if pc.eff <= schedule_start {
                        probe.deposits.clear();
                    } else {
                        let mut kept_deps = Vec::with_capacity(input.deposits.len());
                        for dep in &input.deposits {
                            if !event_known_on(&dep.entered_date, as_known_on)? {
                                continue;
                            }
                            let Some(dep_eff) = Ymd::parse(&dep.effective_date) else {
                                continue;
                            };
                            if dep_eff >= pc.eff || deposit_returned_as_of(dep, snapshot, as_known_on)? {
                                continue;
                            }
                            let mut d_clone = dep.clone();
                            for r in &mut d_clone.refunds {
                                if event_known_on(&r.entered_date, as_known_on)? {
                                    if let Some(rd) = Ymd::parse(&r.effective_date) {
                                        if rd <= snapshot && rd > probe_snap {
                                            r.effective_date = probe_snap.to_iso();
                                        }
                                    }
                                }
                            }
                            kept_deps.push(d_clone);
                        }
                        probe.deposits = kept_deps;
                    }
                    let prior_change_idxs: HashSet<usize> = parsed_changes
                        .iter()
                        .filter(|other| {
                            (other.eff, other.idx) < (pc.eff, pc.idx)
                                && !dropped_skip_indices.contains(&other.idx)
                        })
                        .map(|other| other.idx)
                        .collect();
                    let mut kept_changes = Vec::with_capacity(prior_change_idxs.len());
                    for (ci, ch) in input.changes.iter().enumerate() {
                        if prior_change_idxs.contains(&ci) {
                            kept_changes.push(ch.clone());
                        }
                    }
                    probe.changes = kept_changes;
                    if let Some(op_mut) = probe.opening.as_mut() {
                        op_mut.pending_changes.clear();
                    }
                    let probe_rep = evaluate_servicing_loan_with_opts(&probe, true)?;
                    probe_rep
                        .bills
                        .iter()
                        .find(|pb| pb.due_date == target_due.to_iso())
                        .is_some_and(|pb| {
                            pb.total_due_cents > 0
                                && pb.remaining_due_cents == 0
                                && pb.total_paid_cents > 0
                        })
                } else {
                    false
                };
                if already_paid {
                    dropped_skip_indices.insert(pc.idx);
                    warnings.push(ServicingWarning {
                        code: "SKIP_ALREADY_PAID".into(),
                        id: Some(id.clone()),
                        date: Some(target_due.to_iso()),
                        message: format!(
                            "SKIP '{}' targets dueDate {} which was already satisfied by prior payments.",
                            id, target_due
                        ),
                    });
                    continue;
                }
                if is_later {
                    later_changes.push((pc.eff, pc.change));
                    continue;
                }
                let pno = (pos + 1) as u32;
                skipped_set.insert(pno);
                skip_interest_rule_by_period.insert(pno, *interest);
                skip_agreed_on.insert(pno, pc.eff);
                active_change_ids[pos].push(id.clone());
                if *extend_term {
                    if active_due_dates.len() >= max_payments as usize {
                        return Err(format!(
                            "SKIP '{}' with extendTerm exceeds the {} payment limit for {:?}",
                            id, max_payments, input.payment_frequency
                        ));
                    }
                    let last = *active_due_dates.last().unwrap();
                    let last_anchor = post_last_bill_anchor;
                    let next_d =
                        next_due_date_after(last, input.payment_frequency, last_anchor, active_sm_pair);
                    active_due_dates.push(next_d);
                    active_change_ids.push(vec![id.clone()]);
                    period_anchor_days.push(last_anchor);
                    period_sm_pairs.push(active_sm_pair);
                    added_on.push(pc.eff);
                }
            }
            ServicingChange::DueDate {
                id,
                due_date,
                new_due_date,
                due_day,
                ..
            } => {
                let target_due = Ymd::parse(due_date)
                    .ok_or_else(|| format!("Invalid DUE_DATE dueDate: {}", due_date))?;
                let new_due = Ymd::parse(new_due_date)
                    .ok_or_else(|| format!("Invalid DUE_DATE newDueDate: {}", new_due_date))?;
                // Issue #78: validate optional explicit dueDay (1..=31) against newDueDate
                let target_anchor = if let Some(dd) = *due_day {
                    if !(1..=31).contains(&dd) {
                        return Err(format!("DUE_DATE dueDay {} must be 1..=31", dd));
                    }
                    let expected_day = dd.min(days_in_month(new_due.year, new_due.month));
                    if new_due.day != expected_day {
                        return Err(format!(
                            "DUE_DATE dueDay {} does not match newDueDate {} (expected day {})",
                            dd, new_due, expected_day
                        ));
                    }
                    dd
                } else {
                    new_due.day
                };
                let pos = match active_due_dates.iter().position(|&d| d == target_due) {
                    Some(p) => p,
                    None if is_later => 0,
                    None => return Err(not_a_due_date("DUE_DATE", id, target_due, &active_due_dates)),
                };
                if target_due < pc.eff {
                    warnings.push(ServicingWarning {
                        code: "CHANGE_AFTER_DUE_DATE".into(),
                        id: Some(id.clone()),
                        date: Some(pc.eff.to_iso()),
                        message: format!(
                            "DUE_DATE '{}' has effectiveDate {} after dueDate {} and was not applied. To apply a retroactive agreement, set effectiveDate to '{}' and enteredDate to '{}'.",
                            id, pc.eff, target_due, target_due, pc.eff
                        ),
                    });
                    continue;
                }
                applied_due_date_changes += 1;
                if is_later {
                    later_changes.push((pc.eff, pc.change));
                    continue;
                }
                // Preserve prior anchor day for the transition period itself (B4: April 15 -> June 1 uses 15th),
                // then follow `target_anchor` for all subsequent bills (and after the last bill, #72 & #78)!
                let prev_anchor = period_anchor_days[pos];
                overridden_bill_dates_init.remove(&active_due_dates[pos]);
                active_due_dates[pos] = new_due;
                active_change_ids[pos].push(id.clone());
                if input.payment_frequency == PaymentFrequency::SemiMonthly {
                    active_sm_pair = PaymentFrequency::default_semi_monthly_pair(target_anchor);
                }
                post_last_bill_anchor =
                    input.payment_frequency.month_end_due_day(input.convention, target_anchor, active_sm_pair);
                // A due date moved to the end of February ends this period on the same day number the next one starts from (#201, #210, #215).
                period_anchor_days[pos] =
                    if moved_period_takes_new_due_day(input.convention, new_due) {
                        post_last_bill_anchor
                    } else {
                        prev_anchor
                    };
                let mut prev_shifted = new_due;
                for k in (pos + 1)..active_due_dates.len() {
                    let step = (k - pos) as u32;
                    let shifted = if input.payment_frequency == PaymentFrequency::Monthly {
                        new_due.add_months(step as i32, Some(target_anchor))
                    } else if input.payment_frequency == PaymentFrequency::SemiMonthly {
                        PaymentFrequency::next_semi_monthly_on_pair(prev_shifted, active_sm_pair, false)
                    } else {
                        input.payment_frequency.due_date_for_period(new_due, step)
                    };
                    overridden_bill_dates_init.remove(&active_due_dates[k]);
                    active_due_dates[k] = shifted;
                    active_change_ids[k].push(id.clone());
                    period_anchor_days[k] = post_last_bill_anchor;
                    period_sm_pairs[k] = active_sm_pair;
                    prev_shifted = shifted;
                }
            }
            ServicingChange::Term {
                id,
                add_payments,
                payment,
                first_due_date,
                ..
            } => {
                let added_now = if is_later { 0 } else { *add_payments };
                let new_len = active_due_dates
                    .len()
                    .checked_add(added_now as usize)
                    .ok_or_else(|| "TERM addPayments overflowed".to_string())?;
                if new_len > max_payments as usize {
                    return Err(format!(
                        "TERM '{}' adding {} payments would reach {} payments, exceeding the {} payment limit for {:?}",
                        id, add_payments, new_len, max_payments, input.payment_frequency
                    ));
                }
                let fd_opt = match first_due_date.as_deref().filter(|s| !s.trim().is_empty()) {
                    Some(s) => Some(
                        Ymd::parse(s).ok_or_else(|| format!("Invalid TERM firstDueDate: {}", s))?,
                    ),
                    None => None,
                };
                for _ in 0..added_now {
                    let last = *active_due_dates.last().unwrap_or(&schedule_start);
                    let last_anchor = post_last_bill_anchor;
                    let next_d =
                        next_due_date_after(last, input.payment_frequency, last_anchor, active_sm_pair);
                    active_due_dates.push(next_d);
                    active_change_ids.push(vec![id.clone()]);
                    period_anchor_days.push(last_anchor);
                    period_sm_pairs.push(active_sm_pair);
                    added_on.push(pc.eff);
                }
                if *add_payments > 0 {
                    applied_term_changes += 1;
                }
                term_recalc_after.push((pc.eff, *payment, id.clone(), fd_opt));
                if is_later {
                    later_changes.push((pc.eff, pc.change));
                }
            }
            ServicingChange::Payment {
                id,
                payment_cents,
                first_due_date,
                last_due_date,
                ..
            } => {
                if !(0..=MAX_MONETARY_CENTS).contains(payment_cents) {
                    return Err("PAYMENT change paymentCents out of range".into());
                }
                let fd = Ymd::parse(first_due_date)
                    .ok_or_else(|| format!("Invalid PAYMENT firstDueDate: {}", first_due_date))?;
                let ld = match last_due_date {
                    Some(s) => Some(Ymd::parse(s).ok_or_else(|| format!("Invalid PAYMENT lastDueDate: {}", s))?),
                    None => None,
                };
                applied_payment_changes += 1;
                dated_payment_changes.push((id.clone(), pc.eff, fd, ld, *payment_cents));
                if is_later {
                    later_changes.push((pc.eff, pc.change));
                }
            }
            ServicingChange::Rate { id, until, .. } => {
                let until_d = until.as_ref().and_then(|s| Ymd::parse(s));
                applied_rate_changes += 1;
                for (pos, &due) in active_due_dates.iter().enumerate() {
                    if due >= pc.eff && until_d.is_none_or(|u| due < u) && !active_change_ids[pos].contains(id) {
                        active_change_ids[pos].push(id.clone());
                    }
                }
            }
            ServicingChange::AccrualSuspend { id, .. } | ServicingChange::AccrualResume { id, .. } => {
                for (pos, &due) in active_due_dates.iter().enumerate() {
                    if due >= pc.eff && !active_change_ids[pos].contains(id) {
                        active_change_ids[pos].push(id.clone());
                    }
                }
            }
            _ => {}
        }
    }
    total_terms = active_due_dates.len() as u32;

    // Build chronological ICMA / 30/360 anchor-day transition schedule (#53, #69, #72, #78, #87, #166)
    let mut anchor_schedule: Vec<(Ymd, u8)> = Vec::new();
    let initial_anchor_day = period_anchor_days
        .get(onboarding_unpaid_count)
        .copied()
        .unwrap_or(first_due_anchor_day);
    let p1_due = active_due_dates.get(onboarding_unpaid_count).copied();
    let p1_clamp_31st = |feb_day: u8| -> bool {
        match opening_parsed.as_ref() {
            None => us30_period_clamps_31st(start, p1_due, feb_day),
            Some(po) => match po.current_period_start {
                Some(ps) => us30_period_clamps_31st(ps, p1_due, feb_day),
                None => feb_day >= 30,
            },
        }
    };
    let is_364_freq = |f: PaymentFrequency| {
        matches!(f, PaymentFrequency::Weekly | PaymentFrequency::BiWeekly)
    };
    let init_p1_freq = opening_parsed
        .as_ref()
        .and_then(|po| po.op.current_period_payment_frequency)
        .unwrap_or(input.payment_frequency);
    let anchor_code_for_period = |clamp_31st: bool, feb_day: u8, freq: PaymentFrequency| -> u8 {
        if input.convention == DayCountConvention::Thirty360Us {
            if !use_anchor_for_conv {
                encode_us30_anchor(0, feb_day >= 30)
            } else {
                encode_us30_anchor(feb_day, clamp_31st)
            }
        } else if input.convention == DayCountConvention::ActualActualIcma {
            encode_icma_anchor(feb_day, is_364_freq(freq))
        } else {
            feb_day
        }
    };
    let anchor_origin = opening_parsed
        .as_ref()
        .and_then(|po| po.current_period_start)
        .map_or(schedule_start, |ps| ps.min(schedule_start));
    let first_period_uses_anchor = !use_anchor_for_conv
        && opening_parsed
            .as_ref()
            .and_then(|po| po.op.current_period_payment_frequency)
            .is_some_and(|pf| matches!(pf, PaymentFrequency::Monthly | PaymentFrequency::SemiMonthly));
    if use_anchor_for_conv {
        let mut prev_code = anchor_code_for_period(p1_clamp_31st(initial_anchor_day), initial_anchor_day, init_p1_freq);
        anchor_schedule.push((anchor_origin, prev_code));
        for k in (onboarding_unpaid_count + 1)..active_due_dates.len() {
            let code_k = anchor_code_for_period(
                us30_period_clamps_31st(active_due_dates[k - 1], Some(active_due_dates[k]), period_anchor_days[k]),
                period_anchor_days[k],
                input.payment_frequency,
            );
            if code_k != prev_code {
                anchor_schedule.push((active_due_dates[k - 1], code_k));
                prev_code = code_k;
            }
        }
        // Issue #72: if the final bill's due date was moved, transition anchor after the final bill too!
        if let Some(&last_due) = active_due_dates.last() {
            let post_code = anchor_code_for_period(post_last_bill_anchor >= 30, post_last_bill_anchor, input.payment_frequency);
            if post_code != prev_code {
                anchor_schedule.push((last_due, post_code));
            }
        }
    } else if first_period_uses_anchor {
        let p1_code = if input.convention == DayCountConvention::Thirty360Us {
            encode_us30_anchor(initial_anchor_day, p1_clamp_31st(initial_anchor_day))
        } else {
            initial_anchor_day
        };
        anchor_schedule.push((anchor_origin, p1_code));
        if let Some(&first_due) = active_due_dates.get(onboarding_unpaid_count) {
            let post_code = if input.convention == DayCountConvention::Thirty360Us {
                encode_us30_anchor(0, post_last_bill_anchor >= 30)
            } else {
                0
            };
            if post_code != p1_code {
                anchor_schedule.push((first_due, post_code));
            }
        }
    } else if input.convention == DayCountConvention::Thirty360Us {
        // Weekly/BiWeekly THIRTY_360_US (#87 + #166): no Feb-EOM stretch, strictly additive on the 31st.
        let wk_code = encode_us30_anchor(0, initial_anchor_day >= 30);
        anchor_schedule.push((anchor_origin, wk_code));
    }
    let effective_first_anchor = initial_anchor_day;
    let effective_anchor_opt =
        if use_anchor_for_conv || first_period_uses_anchor || input.convention == DayCountConvention::Thirty360Us {
            anchor_schedule.first().map(|&(_, c)| c)
        } else {
            None
        };
    let anchor_schedule = std::cell::RefCell::new(anchor_schedule);
    // The code that the interest up to `day` was counted with (#210).
    let code_before = |day: Ymd| anchor_schedule.borrow().iter().rev().find(|&&(d, _)| d < day).map(|&(_, code)| code);

    // Map per-term fees
    let mut fee_map: HashMap<u32, i64> = HashMap::new();
    for f in &input.per_term_fees {
        if !(0..=MAX_MONETARY_CENTS).contains(&f.fee_cents) {
            return Err(format!("Per-term fee must be 0..{}", MAX_MONETARY_CENTS));
        }
        let entry = fee_map.entry(f.period).or_insert(0);
        *entry = checked_add_i64(*entry, f.fee_cents, "perTermFees")?;
        if *entry > MAX_MONETARY_CENTS {
            return Err(format!("Combined per-term fees exceed {}", MAX_MONETARY_CENTS));
        }
    }

    // Parse dated fees (#33, #84) + opening unpaid fees (#35)
    let mut dated_fees: Vec<DatedFeeState> = Vec::new();
    if opening_unpaid_fees > 0 {
        dated_fees.push(DatedFeeState {
            id: "OPENING_FEES".into(),
            effective_date: schedule_start,
            amount_cents: opening_unpaid_fees,
            kind: DatedFeeKind::Other,
            waived_date: None,
            paid_cents: 0,
            paid_by: Vec::new(),
        });
    }
    for f in &input.fees {
        if !event_known_on(&f.entered_date, as_known_on)? {
            continue;
        }
        let eff = Ymd::parse(&f.effective_date)
            .ok_or_else(|| format!("Invalid fee effectiveDate for {}: {}", f.id, f.effective_date))?;
        if !(0..=MAX_MONETARY_CENTS).contains(&f.amount_cents) {
            return Err(format!("Fee {} amountCents out of range", f.id));
        }
        // Issue #84: honor `waiveEnteredDate` (or fall back to `waivedDate`) under `asKnownOnDate`
        let waive_entered_ymd = match f.waive_entered_date.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(s) => Some(
                Ymd::parse(s).ok_or_else(|| format!("Invalid fee waiveEnteredDate for {}: {}", f.id, s))?,
            ),
            None => None,
        };
        let waived = match f.waived_date.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(s) => {
                let wd = Ymd::parse(s)
                    .ok_or_else(|| format!("Invalid fee waivedDate for {}: {}", f.id, s))?;
                let known = match (as_known_on, waive_entered_ymd) {
                    (Some(cutoff), Some(wed)) => wed <= cutoff,
                    (Some(cutoff), None) => wd <= cutoff,
                    (None, _) => true,
                };
                if known { Some(wd) } else { None }
            }
            None => None,
        };
        let bill_due_date_opt = match f.bill_due_date.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(s) => {
                let _ = Ymd::parse(s)
                    .ok_or_else(|| format!("Invalid fee billDueDate for {}: {}", f.id, s))?;
                Some(s)
            }
            None => None,
        };
        let _ = bill_due_date_opt;
        dated_fees.push(DatedFeeState {
            id: f.id.clone(),
            effective_date: eff,
            amount_cents: f.amount_cents,
            kind: f.kind,
            waived_date: waived,
            paid_cents: 0,
            paid_by: Vec::new(),
        });
    }
    dated_fees.sort_by_key(|f| f.effective_date);

    // Parse dated interest adjustments (#41, filtered by as_known_on)
    let mut parsed_int_adjs: Vec<(Ymd, usize, &ServicingInterestAdjustment)> = Vec::new();
    for (idx, adj) in input.interest_adjustments.iter().enumerate() {
        if !event_known_on(&adj.entered_date, as_known_on)? {
            continue;
        }
        let eff = Ymd::parse(&adj.effective_date)
            .ok_or_else(|| format!("Invalid interestAdjustment effectiveDate for {}: {}", adj.id, adj.effective_date))?;
        if !adj.amount_cents.checked_abs().is_some_and(|v| v <= MAX_MONETARY_CENTS) {
            return Err(format!("Interest adjustment {} amountCents out of range", adj.id));
        }
        parsed_int_adjs.push((eff, idx, adj));
    }
    parsed_int_adjs.sort_by_key(|(d, idx, _)| (*d, *idx));
    let mut total_interest_adjustments_cents = 0i64;
    let mut interest_adjustment_records: Vec<ServicingInterestAdjustmentRecord> =
        Vec::with_capacity(parsed_int_adjs.len());
    for &(eff, _, adj) in &parsed_int_adjs {
        let applied = eff <= snapshot;
        if applied {
            total_interest_adjustments_cents = checked_add_i64(
                total_interest_adjustments_cents,
                adj.amount_cents,
                "totalInterestAdjustmentsCents",
            )?;
        }
        interest_adjustment_records.push(ServicingInterestAdjustmentRecord {
            id: adj.id.clone(),
            effective_date: eff.to_iso(),
            amount_cents: adj.amount_cents,
            reason: adj.reason.clone(),
            applied_as_of_snapshot: applied,
        });
    }

    // Parse balance modifications (filtered by as_known_on)
    let mut bal_mods: Vec<(Ymd, i64)> = Vec::new();
    for bm in &input.balance_modifications {
        if !event_known_on(&bm.entered_date, as_known_on)? {
            continue;
        }
        let d = Ymd::parse(&bm.effective_date)
            .ok_or_else(|| format!("Invalid balance mod date: {}", bm.effective_date))?;
        if !bm.amount_cents.checked_abs().is_some_and(|v| v <= MAX_MONETARY_CENTS) {
            return Err(format!(
                "Balance modification amount magnitude must be <= {}",
                MAX_MONETARY_CENTS
            ));
        }
        bal_mods.push((d, bm.amount_cents));
    }
    bal_mods.sort_by_key(|(d, _)| *d);

    // 1. Build scheduled bills (Issue #23: never bill more than agreed payment; carry excess interest forward)
    let mut current_pmt = initial_pmt;
    let mut current_rate_m = effective_base_rate_m;
    let mut balance = bill_build_start_balance;
    let mut prev_due = if let Some(po) = &opening_parsed {
        if input.billing_model != BillingModel::DailySimpleInterest {
            opening_charged_through
                .filter(|&ct| po.next_due.is_none_or(|nd| ct < nd))
                .or(po.current_period_start)
                .unwrap_or(schedule_start)
        } else {
            po.current_period_start.unwrap_or(schedule_start)
        }
    } else {
        schedule_start
    };
    let mut bills: Vec<ServicingBill> = Vec::with_capacity(total_terms as usize);
    let mut bill_dates: Vec<(Ymd, Ymd)> = Vec::with_capacity(total_terms as usize);
    let mut deferred_carried_after: Vec<i64> = Vec::with_capacity(total_terms as usize);
    let mut next_bill_carried_after: Vec<i64> = Vec::with_capacity(total_terms as usize);
    let mut at_end_carried_after: Vec<i64> = Vec::with_capacity(total_terms as usize);
    let mut is_io_bill: Vec<bool> = Vec::with_capacity(total_terms as usize);
    let mut deferred_interest: i64 = opening_deferred_int;
    let mut rem_opening_sa: i64 = opening_set_aside_cents;
    let mut skip_next_bill_add: i64 = opening_next_bill_int;
    let mut skip_at_end_interest: i64 = opening_at_end_int;
    let mut skipped_month_int: Vec<i64> = vec![0; active_due_dates.len()];
    let mut waived_skip_intervals: Vec<(Ymd, Ymd)> = Vec::new();
    let mut at_end_skip_intervals: Vec<(Ymd, Ymd)> = Vec::new();
    let mob_period_by_days_sched = input.partial_months.period_length_is_by_days();
    let mob_extra_by_days_sched = input.partial_months.extra_principal_is_by_days();
    let bill_period_accrued_by_due: std::cell::RefCell<HashMap<Ymd, i64>> =
        std::cell::RefCell::new(HashMap::new());

    let mut applied_term_recalcs: HashSet<usize> = HashSet::new();
    // #194: Without an agreed payment, an advance (or principal taken off) sets a new one (#105).
    // Recorded by its effective date so later changes and `closingSnapshot` keep it.
    let mut advance_payments: std::collections::BTreeMap<Ymd, i64> = std::collections::BTreeMap::new();
    // #195: The payment in `opening` already follows a temporary rate that took effect before the hand-over.
    let payment_follows = |d: Ymd| {
        opening_parsed.as_ref().is_some_and(|po| {
            let carried = |c: &ServicingChange| {
                matches!(
                    c,
                    ServicingChange::Rate { effective_date, until: Some(_), .. }
                    if Ymd::parse(effective_date) == Some(d)
                )
            };
            (d < po.as_of || po.op.pending_changes.iter().any(carried))
                && rate_first_due_by_eff.get(&d).is_none_or(|&first| first <= po.as_of)
        })
    };
    let mut mod_idx = 0usize;
    while mod_idx < bal_mods.len() && bal_mods[mod_idx].0 < schedule_start {
        mod_idx += 1;
    }

    for (idx, &due) in active_due_dates.iter().enumerate() {
        let period = (idx + 1) as u32;
        let sched_freq = if idx == onboarding_unpaid_count {
            init_p1_freq
        } else {
            input.payment_frequency
        };
        let sched_ppy_u32 = sched_freq.periods_per_year_u32();
        let anchor_d = period_anchor_days[idx];
        let anchor_d_opt = if input.convention == DayCountConvention::Thirty360Us {
            let clamp_31 = if idx == onboarding_unpaid_count {
                p1_clamp_31st(anchor_d)
            } else if idx > onboarding_unpaid_count {
                us30_period_clamps_31st(active_due_dates[idx - 1], Some(due), anchor_d)
            } else {
                anchor_d >= 30
            };
            if first_period_uses_anchor && idx == onboarding_unpaid_count {
                Some(encode_us30_anchor(anchor_d, clamp_31))
            } else {
                Some(anchor_code_for_period(clamp_31, anchor_d, sched_freq))
            }
        } else if input.convention == DayCountConvention::ActualActualIcma {
            Some(encode_icma_anchor(anchor_d, is_364_freq(sched_freq)))
        } else if use_anchor_for_conv || (first_period_uses_anchor && idx == onboarding_unpaid_count) {
            Some(anchor_d)
        } else {
            None
        };
        let mut cids = active_change_ids[idx].clone();

        // Onboarding unpaid past-due bills (#35, #68, #69)
        if let Some(po) = &opening_parsed {
            if idx < onboarding_unpaid_count {
                let (_, rem_c, rem_p_opt, rem_i_opt) = po.unpaid_bills[idx];
                let (sched_i, sched_p) = match (rem_i_opt, rem_p_opt) {
                    (Some(ri), Some(rp)) => (ri, rp),
                    (Some(ri), None) => (ri, (rem_c - ri).max(0)),
                    (None, Some(rp)) => ((rem_c - rp).max(0), rp),
                    (None, None) => (0, rem_c),
                };
                let open_ymd = due;
                bill_dates.push((open_ymd, due));
                deferred_carried_after.push(opening_deferred_int);
                next_bill_carried_after.push(opening_next_bill_int);
                at_end_carried_after.push(opening_at_end_int);
                is_io_bill.push(false);
                bills.push(ServicingBill {
                    bill_no: period,
                    period_start: due.to_iso(),
                    open_date: open_ymd.to_iso(),
                    due_date: due.to_iso(),
                    annual_rate_bps: (current_rate_m + 50) / 100,
                    annual_rate_pct: (current_rate_m as f64) / 10_000.0,
                    opening_balance_cents: balance,
                    balance_mod_cents: 0,
                    scheduled_interest_cents: sched_i,
                    scheduled_fees_cents: 0,
                    scheduled_principal_cents: sched_p,
                    total_due_cents: rem_c,
                    paid_interest_cents: 0,
                    paid_fees_cents: 0,
                    paid_principal_cents: 0,
                    total_paid_cents: 0,
                    remaining_due_cents: rem_c,
                    closing_balance_cents: balance,
                    status: "UPCOMING".into(),
                    days_past_due: 0,
                    split_payment: false,
                    payments: Vec::new(),
                    change_ids: cids,
                    late_fee_credit_cents: 0,
                });
                continue;
            }
        }

        let period_start = prev_due;
        if due <= period_start {
            return Err(format!(
                "Bill #{} dueDate {} must be strictly after previous period end {}",
                period, due, period_start
            ));
        }

        let opening_before_mod = balance;
        let mut mod_delta = 0i64;
        let mut period_mods: Vec<(Ymd, i64)> = Vec::new();
        // #145 Small #2: A balance advance dated on a due date counts from the next bill onward (not the bill due that day).
        while mod_idx < bal_mods.len()
            && (bal_mods[mod_idx].0 < due
                || (idx + 1 == active_due_dates.len() && bal_mods[mod_idx].0 == due))
        {
            let (md, amt) = bal_mods[mod_idx];
            mod_idx += 1;
            if md <= snapshot {
                mod_delta = checked_add_i64(mod_delta, amt, "balanceModCents")?;
                period_mods.push((md, amt));
            }
        }

        let post_opening_idx_early = idx.saturating_sub(onboarding_unpaid_count) as u32;
        let is_io_early = post_opening_idx_early < active_io_periods && period < total_terms;
        let opening_mid_month_stub = if idx == onboarding_unpaid_count && is_io_early {
            opening_parsed.as_ref().and_then(|po| {
                if po.as_of <= period_start || po.as_of >= due {
                    return None;
                }
                    let pre_stub = if input.billing_model == BillingModel::DailySimpleInterest {
                        let ub_int: i64 = po
                            .op
                            .unpaid_bills
                            .iter()
                            .map(|ub| ub.remaining_interest_cents.unwrap_or(ub.remaining_cents))
                            .sum();
                        po.op
                            .current_period_unpaid_interest_cents
                            .unwrap_or_else(|| (po.op.unpaid_interest_cents - ub_int).max(0))
                    } else {
                        po.op.accrued_since_due_date_cents
                    };
                if pre_stub > 0 {
                    Some((po.as_of, pre_stub, po.op.principal_cents))
                } else {
                    None
                }
            })
        } else {
            None
        };
        let mut period_accrued = 0i64;
        if let Some((handoff_d, pre_stub, post_handoff_prin)) = opening_mid_month_stub {
            // #145 Small #8: Preserve pre-handoff stub interest accrued in `[period_start, opening.asOf)`.
            let mut seg_bal = post_handoff_prin;
            let mut seg_cursor = handoff_d;
            period_accrued = pre_stub;
            for &(md, amt) in &period_mods {
                if md > seg_cursor {
                    if seg_bal > 0 {
                        let (seg_int, _) = accrue_across_rates_exact(
                            seg_bal,
                            seg_cursor,
                            md,
                            effective_base_rate_m,
                            &rate_overrides_m,
                            input.convention,
                            input.rounding_mode,
                            anchor_d_opt,
                            sched_ppy_u32,
                            None,
                            None,
                        )?;
                        period_accrued = checked_add_i64(period_accrued, seg_int, "periodAccruedInterestCents")?;
                    }
                    seg_cursor = md;
                }
                seg_bal = checked_add_i64(seg_bal, amt, "segmentBalanceCents")?.max(0);
            }
            if due > seg_cursor && seg_bal > 0 {
                let (tail_int, _) = accrue_across_rates_exact(
                    seg_bal,
                    seg_cursor,
                    due,
                    effective_base_rate_m,
                    &rate_overrides_m,
                    input.convention,
                    input.rounding_mode,
                    anchor_d_opt,
                    sched_ppy_u32,
                    None,
                    None,
                )?;
                period_accrued = checked_add_i64(period_accrued, tail_int, "periodAccruedInterestCents")?;
            }
        } else if input.billing_model == BillingModel::MonthlyOnBalance {
            let open_mob_split = if idx == onboarding_unpaid_count {
                opening_parsed.as_ref().and_then(|po| {
                    let sd = Ymd::parse(po.op.current_period_split_date.as_deref()?)?;
                    let pre_int = po.op.current_period_pre_split_interest_cents?;
                    let anchor = opening_charged_through.or(po.current_period_start).unwrap_or(schedule_start);
                    (period_start == anchor && sd >= period_start && sd <= due)
                        .then_some((sd, pre_int, po.op.current_period_pre_split_whole_share_interest_cents))
                })
            } else {
                None
            };
            let bal_at_due = checked_add_i64(opening_before_mod, mod_delta, "openingBalanceCents")?.max(0);
            if let Some((sd, pre_int, pre_wps)) = open_mob_split {
                let (_, eff_mob_base, eff_mob_rates) = mob_period_rate_plan(
                    &rate_timeline,
                    &rate_overrides_m,
                    effective_base_rate_m,
                    period_start,
                    due,
                    mob_period_by_days_sched,
                    None,
                );
                let wps = mob_whole_period_share_at(
                    period_start,
                    due,
                    period_start,
                    due,
                    sched_freq,
                    anchor_d,
                    period_sm_pairs.get(idx).copied().unwrap_or(active_sm_pair),
                    idx == onboarding_unpaid_count
                        && opening_parsed
                            .as_ref()
                            .is_some_and(|po| po.op.current_period_forced_by_days),
                    rate_timeline.has_suspension_in(period_start, due),
                );
                let mut seg_bal = opening_before_mod;
                let mut seg_cursor = sd;
                period_accrued = if wps.is_some() { pre_wps.unwrap_or(pre_int) } else { pre_int };
                for &(md, amt) in &period_mods {
                    if md > seg_cursor {
                        if seg_bal > 0 {
                            let (seg_int, _) = mob_accrue_across_rates_and_anchors(
                                seg_bal,
                                seg_cursor,
                                md,
                                eff_mob_base,
                                &eff_mob_rates,
                                input.convention,
                                input.rounding_mode,
                                effective_anchor_opt,
                                &anchor_schedule.borrow(),
                                sched_ppy_u32,
                                wps,
                                None,
                                None,
                            )?;
                            period_accrued = checked_add_i64(period_accrued, seg_int, "periodAccruedInterestCents")?;
                        }
                        seg_cursor = md;
                    }
                    seg_bal = checked_add_i64(seg_bal, amt, "segmentBalanceCents")?.max(0);
                }
                if due > seg_cursor && seg_bal > 0 {
                    let (tail_int, _) = mob_accrue_across_rates_and_anchors(
                        seg_bal,
                        seg_cursor,
                        due,
                        eff_mob_base,
                        &eff_mob_rates,
                        input.convention,
                        input.rounding_mode,
                        effective_anchor_opt,
                        &anchor_schedule.borrow(),
                        sched_ppy_u32,
                        wps,
                        None,
                        None,
                    )?;
                    period_accrued = checked_add_i64(period_accrued, tail_int, "periodAccruedInterestCents")?;
                }
            } else if bal_at_due > 0 {
                let (has_mid_split, eff_mob_base, eff_mob_rates) = mob_period_rate_plan(
                    &rate_timeline,
                    &rate_overrides_m,
                    effective_base_rate_m,
                    period_start,
                    due,
                    mob_period_by_days_sched,
                    None,
                );
                let is_whole_std = sched_freq.is_whole_period(
                    period_start,
                    due,
                    anchor_d,
                    period_sm_pairs.get(idx).copied().unwrap_or(active_sm_pair),
                );
                if mob_extra_by_days_sched && period_mods.iter().any(|&(md, _)| md > period_start && md < due) {
                    let wps = mob_whole_period_share_at(
                        period_start,
                        due,
                        period_start,
                        due,
                        sched_freq,
                        anchor_d,
                        period_sm_pairs.get(idx).copied().unwrap_or(active_sm_pair),
                        false,
                        rate_timeline.has_suspension_in(period_start, due),
                    );
                    let mut seg_bal = opening_before_mod;
                    let mut seg_cursor = period_start;
                    for (md, amt) in period_mods.iter().copied().chain(std::iter::once((due, 0))) {
                        if md > seg_cursor && seg_bal > 0 {
                            let (seg_int, _) = mob_accrue_across_rates_and_anchors(
                                seg_bal,
                                seg_cursor,
                                md,
                                eff_mob_base,
                                &eff_mob_rates,
                                input.convention,
                                input.rounding_mode,
                                anchor_d_opt,
                                &[],
                                sched_ppy_u32,
                                wps,
                                None,
                                None,
                            )?;
                            period_accrued = checked_add_i64(period_accrued, seg_int, "periodAccruedInterestCents")?;
                        }
                        seg_cursor = md.max(seg_cursor);
                        seg_bal = checked_add_i64(seg_bal, amt, "segmentBalanceCents")?.max(0);
                    }
                } else if has_mid_split || (mob_period_by_days_sched && !is_whole_std) {
                    let wps = mob_whole_period_share_at(
                        period_start,
                        due,
                        period_start,
                        due,
                        sched_freq,
                        anchor_d,
                        period_sm_pairs.get(idx).copied().unwrap_or(active_sm_pair),
                        false,
                        rate_timeline.has_suspension_in(period_start, due),
                    );
                    let (acc, _) = mob_accrue_across_rates_and_anchors(
                        bal_at_due,
                        period_start,
                        due,
                        eff_mob_base,
                        &eff_mob_rates,
                        input.convention,
                        input.rounding_mode,
                        anchor_d_opt,
                        &[],
                        sched_ppy_u32,
                        wps,
                        None,
                        None,
                    )?;
                    period_accrued = acc;
                } else {
                    let num = (bal_at_due as i128)
                        .checked_mul(eff_mob_base as i128)
                        .ok_or_else(|| "MonthlyOnBalance scheduled interest overflow".to_string())?;
                    let den = (sched_ppy_u32 as i128) * 1_000_000i128;
                    period_accrued = i128_to_i64_checked(
                        round_rational(num, den, input.rounding_mode),
                        "periodAccruedInterestCents",
                    )?;
                }
            }
        } else {
            // Accrue period interest day-by-day across mid-period balance mods & rate overrides
            let open_amort_split = if input.billing_model == BillingModel::Amortized
                && idx == onboarding_unpaid_count
            {
                opening_parsed.as_ref().and_then(|po| {
                    let sd = Ymd::parse(po.op.current_period_split_date.as_deref()?)?;
                    let pre_int = po.op.current_period_pre_split_interest_cents?;
                    (sd >= period_start && sd <= due)
                        .then_some((sd, pre_int, po.op.current_period_stub_principal_cents))
                })
            } else {
                None
            };
            let (mut seg_bal, mut seg_cursor) =
                if let Some((sd, pre_int, sp_opt)) = open_amort_split {
                    period_accrued = pre_int;
                    (sp_opt.unwrap_or(opening_before_mod), sd)
                } else {
                    (opening_before_mod, period_start)
                };
            for &(md, amt) in &period_mods {
                if md < seg_cursor {
                    continue;
                }
                if md > seg_cursor {
                    if seg_bal > 0 {
                        let (seg_int, _) = accrue_across_rates_exact(
                            seg_bal,
                            seg_cursor,
                            md,
                            effective_base_rate_m,
                            &rate_overrides_m,
                            input.convention,
                            input.rounding_mode,
                            anchor_d_opt,
                            sched_ppy_u32,
                            None,
                            None,
                        )?;
                        period_accrued = checked_add_i64(period_accrued, seg_int, "periodAccruedInterestCents")?;
                    }
                    seg_cursor = md;
                }
                seg_bal = checked_add_i64(seg_bal, amt, "segmentBalanceCents")?.max(0);
            }
            if due > seg_cursor && seg_bal > 0 {
                let (tail_int, _) = accrue_across_rates_exact(
                    seg_bal,
                    seg_cursor,
                    due,
                    effective_base_rate_m,
                    &rate_overrides_m,
                    input.convention,
                    input.rounding_mode,
                    anchor_d_opt,
                    sched_ppy_u32,
                    None,
                    None,
                )?;
                period_accrued = checked_add_i64(period_accrued, tail_int, "periodAccruedInterestCents")?;
            }
        }
        let has_pre_mod_kept_int = skipped_set.contains(&period)
            && opening_parsed.as_ref().is_some_and(|po| {
                if let Some(cur_own) = po.op.current_period_unpaid_interest_cents {
                    po.op.unpaid_interest_cents > cur_own
                } else if input.billing_model == BillingModel::MonthlyOnBalance {
                    po.op.unpaid_interest_cents > 0
                        && po.op.current_period_split_date.as_deref().and_then(Ymd::parse) == Some(period_start)
                        && po.op.current_period_pre_split_interest_cents == Some(0)
                } else {
                    false
                }
            });
        if idx == onboarding_unpaid_count
            && !is_io_early
            && period_mods.is_empty()
            && !rate_overrides_m.iter().any(|&(rd, _)| rd > schedule_start && rd < due)
            && !has_pre_mod_kept_int
        {
            if let Some(si) = opening_parsed
                .as_ref()
                .and_then(|po| po.op.current_period_scheduled_interest_cents)
            {
                period_accrued = si;
            }
        }
        bill_period_accrued_by_due.borrow_mut().insert(due, period_accrued);

        let adjusted_balance = checked_add_i64(opening_before_mod, mod_delta, "openingBalanceCents")?.max(0);
        if adjusted_balance > MAX_MONETARY_CENTS {
            return Err(format!("Adjusted principal balance exceeds {}", MAX_MONETARY_CENTS));
        }
        balance = adjusted_balance;

        // Check dated TERM recalculations strictly after `t_eff` (#98: NEVER alter a bill due on `t_eff` itself!)
        for (ti, (t_eff, t_rule, t_id, t_fd)) in term_recalc_after.iter().enumerate() {
            if after_agreement(*t_eff) {
                continue;
            }
            let starts_here = match t_fd {
                Some(fd) => due >= *fd,
                None => *t_eff < due,
            };
            if !applied_term_recalcs.contains(&ti) && starts_here {
                applied_term_recalcs.insert(ti);
                if *t_rule == TermChangePaymentRule::Recalculate && balance > 0 {
                    let non_io_start = idx.max(onboarding_unpaid_count + active_io_periods as usize);
                    let rem_dates = if non_io_start < active_due_dates.len() {
                        &active_due_dates[non_io_start..]
                    } else {
                        &active_due_dates[idx..]
                    };
                    let r_now = rate_timeline.contract_rate_at(*t_eff).0;
                    current_pmt = if use_real_dates_solver {
                        solve_level_payment_on_dates(
                            balance,
                            r_now,
                            period_start,
                            rem_dates,
                            input.convention,
                            anchor_d_opt,
                            ppy_u32,
                            balloon_cents,
                        )
                    } else {
                        calc_pmt_equal(balance, r_now, rem_dates.len() as u32)
                    };
                    cids.push(t_id.clone());
                }
            }
        }

        // Effective rate at period start (respecting RateChangePaymentRule — suspensions NEVER recalculate!)
        let new_rate_entry = rate_overrides_m
            .iter()
            .rev()
            .find(|(d, _)| *d <= period_start)
            .copied();
        let new_rate_m = new_rate_entry.map(|(_, r)| r).unwrap_or(effective_base_rate_m);
        let raw_rate_rule = new_rate_entry
            .and_then(|(d, _)| rate_recalc_dates.get(&d).copied())
            .unwrap_or(RateChangePaymentRule::Keep);
        // #195: Do not overwrite `opening.regularPaymentCents` when a temporary rate's Recalculate
        // was already reflected before handoff (still allow SCRA ReduceByInterestSaved).
        let rate_rule = if raw_rate_rule == RateChangePaymentRule::Recalculate
            && new_rate_entry.is_some_and(|(d, _)| payment_follows(d))
        {
            RateChangePaymentRule::Keep
        } else {
            raw_rate_rule
        };
        // A RATE change with its own `firstDueDate` (#98, #125) keeps billing the old payment until that date.
        let rate_waits = rate_rule == RateChangePaymentRule::Recalculate
            && new_rate_entry
                .and_then(|(d, _)| rate_first_due_by_eff.get(&d))
                .is_some_and(|&fd| due < fd);
        let rate_moved = new_rate_m != current_rate_m && !rate_waits;
        // Mid-period balance advances auto-recalculate immediately when no contractPaymentCents is set (#105).
        // Advances dated on a due date roll into the next bill (#145 Small #2).
        let recalc_mod_now = mod_delta != 0 && input.contract_payment_cents.is_none();
        let mut scra_interest_reduction = 0i64;
        if rate_moved || recalc_mod_now {
            if rate_moved && rate_rule == RateChangePaymentRule::ReduceByInterestSaved {
                // 50 U.S.C. § 3937(a) SCRA payment reduction: reduce payment by exact interest forgiven this period
                let scra_to = new_rate_entry
                    .and_then(|(d, _)| {
                        rate_timeline
                            .temporary
                            .iter()
                            .rev()
                            .find(|&&(ce, cu, _, rule)| {
                                rule == RateChangePaymentRule::ReduceByInterestSaved
                                    && ce == d
                                    && cu > period_start
                            })
                            .map(|&(_, cu, _, _)| due.min(cu))
                    })
                    .unwrap_or(due);
                let old_int = try_interest_cents_exact(
                    balance,
                    current_rate_m,
                    period_start,
                    scra_to,
                    input.convention,
                    input.rounding_mode,
                    anchor_d_opt,
                    ppy_u32,
                )?;
                let new_int = try_interest_cents_exact(
                    balance,
                    new_rate_m,
                    period_start,
                    scra_to,
                    input.convention,
                    input.rounding_mode,
                    anchor_d_opt,
                    ppy_u32,
                )?;
                scra_interest_reduction = (old_int - new_int).max(0);
            } else if recalc_mod_now {
                // #194: Level over the bills that ask for principal (excluding IO and already-agreed skipped bills),
                // using only the due dates and rate known on the day of each advance.
                let mut bal_now = opening_before_mod;
                for &(md, amt) in &period_mods {
                    bal_now = checked_add_i64(bal_now, amt, "advanceBalanceCents")?.max(0);
                    if bal_now == 0 {
                        continue;
                    }
                    let dates = due_dates_before
                        .iter()
                        .find(|(eff, dates)| *eff > md && dates.len() > idx)
                        .map_or(&active_due_dates, |(_, dates)| dates);
                    if dates.is_empty() || idx >= dates.len() {
                        continue;
                    }
                    let last = dates.len() - 1;
                    let first = idx.max(onboarding_unpaid_count + active_io_periods as usize).min(last);
                    let skipped = (first..last)
                        .map(|k| (k + 1) as u32)
                        .filter(|p| skipped_set.contains(p) && skip_agreed_on.get(p).is_none_or(|&d| d <= md))
                        .count();
                    let r_now = rate_timeline.contract_rate_at(md).0;
                    let rem_terms = (last + 1).saturating_sub(first).saturating_sub(skipped).max(1) as u32;
                    current_pmt = if use_real_dates_solver && skipped == 0 {
                        solve_level_payment_on_dates(
                            bal_now,
                            r_now,
                            if first > idx { dates[first - 1] } else { period_start },
                            &dates[first..],
                            input.convention,
                            anchor_d_opt,
                            ppy_u32,
                            balloon_cents,
                        )
                    } else {
                        calc_pmt_equal(bal_now, r_now, rem_terms)
                    };
                    if !after_agreement(md) {
                        advance_payments.insert(md, current_pmt);
                    }
                }
            } else if rate_moved && rate_rule == RateChangePaymentRule::Recalculate {
                let rem_dates = &active_due_dates[idx..];
                if balance > 0 && !rem_dates.is_empty() {
                    current_pmt = if use_real_dates_solver {
                        solve_level_payment_on_dates(
                            balance,
                            new_rate_m,
                            period_start,
                            rem_dates,
                            input.convention,
                            anchor_d_opt,
                            ppy_u32,
                            balloon_cents,
                        )
                    } else {
                        calc_pmt_equal(balance, new_rate_m, rem_dates.len() as u32)
                    };
                }
            }
            if rate_rule != RateChangePaymentRule::ReduceByInterestSaved && !rate_waits {
                current_rate_m = new_rate_m;
            }
        }
        // #195: Mid-period carried temporary SCRA rate with paidAheadCents > 0 still reduces the open bill's payment.
        if scra_interest_reduction == 0 && !rate_moved {
            if let Some(po) = opening_parsed.as_ref() {
                if let Some(&(ce, cu, new_rm, RateChangePaymentRule::ReduceByInterestSaved)) =
                    rate_timeline
                        .temporary
                        .iter()
                        .rev()
                        .find(|&&(ce, cu, _, rule)| {
                            rule == RateChangePaymentRule::ReduceByInterestSaved
                                && ce > period_start
                                && ce < due
                                && ce <= po.as_of
                                && cu > po.as_of
                        })
                {
                    let scra_to = due.min(cu);
                    let old_rm = rate_timeline.contract_rate_at(ce.add_days(-1)).0;
                    let old_int = try_interest_cents_exact(
                        balance,
                        old_rm,
                        ce,
                        scra_to,
                        input.convention,
                        input.rounding_mode,
                        anchor_d_opt,
                        ppy_u32,
                    )?;
                    let new_int = try_interest_cents_exact(
                        balance,
                        new_rm,
                        ce,
                        scra_to,
                        input.convention,
                        input.rounding_mode,
                        anchor_d_opt,
                        ppy_u32,
                    )?;
                    scra_interest_reduction = (old_int - new_int).max(0);
                }
            }
        }
        // If active rate was lowered via SCRA ReduceByInterestSaved, compute per-bill interest reduction
        let active_scra_rate = new_rate_entry.and_then(|(d, r)| {
            if rate_recalc_dates.get(&d) == Some(&RateChangePaymentRule::ReduceByInterestSaved) && r < effective_base_rate_m {
                Some((d, r))
            } else {
                None
            }
        });
        if scra_interest_reduction == 0 {
            if let Some((scra_d, scra_r)) = active_scra_rate {
                let scra_to = rate_timeline
                    .temporary
                    .iter()
                    .rev()
                    .find(|&&(ce, cu, _, rule)| {
                        rule == RateChangePaymentRule::ReduceByInterestSaved
                            && ce == scra_d
                            && cu > period_start
                    })
                    .map_or(due, |&(_, cu, _, _)| due.min(cu));
                let old_int = try_interest_cents_exact(
                    balance,
                    effective_base_rate_m,
                    period_start,
                    scra_to,
                    input.convention,
                    input.rounding_mode,
                    anchor_d_opt,
                    ppy_u32,
                )?;
                let new_int = try_interest_cents_exact(
                    balance,
                    scra_r,
                    period_start,
                    scra_to,
                    input.convention,
                    input.rounding_mode,
                    anchor_d_opt,
                    ppy_u32,
                )?;
                scra_interest_reduction = (old_int - new_int).max(0);
            }
        }

        // Dated PAYMENT change override (#34)
        let mut dated_pmt_override: Option<i64> = None;
        for (cid, c_eff, fd, ld, p_cents) in &dated_payment_changes {
            if due >= *c_eff && due >= *fd && ld.is_none_or(|l| due <= l) && !after_agreement(*c_eff) {
                dated_pmt_override = Some(*p_cents);
                cids.push(cid.clone());
            }
        }

        let is_skipped = skipped_set.contains(&period) && period < total_terms;
        let scheduled_fees = if is_skipped { 0 } else { *fee_map.get(&period).unwrap_or(&0) };
        let post_opening_idx = idx.saturating_sub(onboarding_unpaid_count) as u32;
        let is_io = post_opening_idx < active_io_periods && period < total_terms;
        is_io_bill.push(is_io);

        let (scheduled_interest, scheduled_principal) = if is_skipped {
            skipped_month_int[idx] = period_accrued;
            let s_rule = skip_interest_rule_by_period
                .get(&period)
                .copied()
                .unwrap_or(SkipInterestRule::NextPayments);
            match s_rule {
                SkipInterestRule::Waived => {
                    waived_skip_intervals.push((period_start, due));
                }
                SkipInterestRule::NextBill => {
                    skip_next_bill_add = checked_add_i64(skip_next_bill_add, period_accrued, "skipNextBillAddCents")?;
                }
                SkipInterestRule::AtEnd => {
                    skip_at_end_interest = checked_add_i64(skip_at_end_interest, period_accrued, "skipAtEndInterestCents")?;
                    at_end_skip_intervals.push((period_start, due));
                }
                SkipInterestRule::NextPayments => {
                    deferred_interest = checked_add_i64(deferred_interest, period_accrued, "deferredInterestCents")?;
                }
            }
            (0i64, 0i64)
        } else {
            let add_now = skip_next_bill_add;
            skip_next_bill_add = 0;
            let end_now = if period == total_terms {
                let v = skip_at_end_interest;
                skip_at_end_interest = 0;
                v
            } else {
                0
            };
            let total_int = checked_add_i64(
                checked_add_i64(
                    checked_add_i64(period_accrued, deferred_interest, "scheduledInterestCents")?,
                    add_now,
                    "scheduledInterestCents",
                )?,
                end_now,
                "scheduledInterestCents",
            )?;
            if period == total_terms {
                deferred_interest = 0;
                let sa_final = rem_opening_sa;
                rem_opening_sa = 0;
                (total_int, checked_add_i64(balance, sa_final, "finalBillPrincipal")?)
            } else if is_io {
                deferred_interest = 0;
                (total_int, 0)
            } else {
                let eff_base = match dated_pmt_override
                    .or_else(|| pay_override_map.get(&period).copied())
                {
                    Some(ov_p) => ov_p,
                    None => (current_pmt - scra_interest_reduction).max(0),
                };
                let target_pmt = checked_add_i64(eff_base, add_now, "targetPaymentCents")?;
                // Issue #23: never bill more than the agreed payment (+ explicit NEXT_BILL skip interest); carry excess forward
                let int_billed = total_int.min(target_pmt);
                deferred_interest = total_int - int_billed;
                let max_non_balloon = (balance - balloon_cents).max(0);
                let prin_billed = (target_pmt - int_billed).min(max_non_balloon);
                let sa_billed = if balance == prin_billed && balloon_cents == 0 {
                    (target_pmt - int_billed - prin_billed).min(rem_opening_sa)
                } else {
                    0
                };
                rem_opening_sa -= sa_billed;
                // The bill that pays the last of the principal also takes waiting `AT_END` interest, up to the payment (#128).
                let end_billed = if balance == prin_billed && balloon_cents == 0 && rem_opening_sa == 0 {
                    (target_pmt - int_billed - prin_billed - sa_billed).min(skip_at_end_interest)
                } else {
                    0
                };
                skip_at_end_interest -= end_billed;
                (
                    checked_add_i64(int_billed, end_billed, "scheduledInterestCents")?,
                    checked_add_i64(prin_billed, sa_billed, "scheduledPrincipalCents")?,
                )
            }
        };

        let closing = (balance - scheduled_principal).max(0);
        // Issue #32: by default (`fees_count_toward_delinquency == false`), installment totalDue excludes fees
        let installment_due = checked_add_i64(scheduled_interest, scheduled_principal, "totalDueCents")?;
        let total_due = if input.fees_count_toward_delinquency {
            checked_add_i64(installment_due, scheduled_fees, "totalDueCents")?
        } else {
            installment_due
        };

        let open_ymd = if input.pre_bill_days > 0 {
            let shifted = due.add_days(-(input.pre_bill_days as i64));
            if shifted < period_start { period_start } else { shifted }
        } else {
            due
        };
        if !(0..=9999).contains(&open_ymd.year) {
            return Err(format!(
                "Open date year {} for period {} exceeds supported 4-digit ISO year range (0000..=9999)",
                open_ymd.year, period
            ));
        }
        bill_dates.push((open_ymd, due));
        deferred_carried_after.push(deferred_interest);
        next_bill_carried_after.push(skip_next_bill_add);
        at_end_carried_after.push(skip_at_end_interest);
        bills.push(ServicingBill {
            bill_no: period,
            period_start: period_start.to_iso(),
            open_date: open_ymd.to_iso(),
            due_date: due.to_iso(),
            annual_rate_bps: (new_rate_m + 50) / 100,
            annual_rate_pct: (new_rate_m as f64) / 10_000.0,
            opening_balance_cents: opening_before_mod,
            balance_mod_cents: mod_delta,
            scheduled_interest_cents: scheduled_interest,
            scheduled_fees_cents: scheduled_fees,
            scheduled_principal_cents: scheduled_principal,
            total_due_cents: total_due,
            paid_interest_cents: 0,
            paid_fees_cents: 0,
            paid_principal_cents: 0,
            total_paid_cents: 0,
            remaining_due_cents: total_due,
            closing_balance_cents: closing,
            status: "UPCOMING".into(),
            days_past_due: 0,
            split_payment: false,
            payments: Vec::new(),
            change_ids: cids,
            late_fee_credit_cents: 0,
        });
        balance = closing;
        prev_due = due;
    }

    // Issue #52 & #69: If onboarding had cash already paid ahead toward post-opening bill(s), pre-credit FIFO cleanly.
    if opening_paid_ahead_cents > 0 {
        let mut pa_rem = opening_paid_ahead_cents;
        for b in bills.iter_mut().skip(onboarding_unpaid_count) {
            if pa_rem <= 0 {
                break;
            }
            let cap = pa_rem.min(b.remaining_due_cents);
            let pi = cap.min(b.scheduled_interest_cents);
            let pp = (cap - pi).min(b.scheduled_principal_cents);
            let spent = pi + pp;
            b.paid_interest_cents += pi;
            b.paid_principal_cents += pp;
            b.total_paid_cents += spent;
            b.remaining_due_cents = (b.remaining_due_cents - spent).max(0);
            pa_rem -= spent;
        }
    }

    // Issue #68, #82, #97, #98, #105, #106: Unified live chronological recalculation / tail rebuild!
    // Changes already entered for a later date (e.g. temporary rate `until > snapshot`) belong in the bills too (#105).
    let last_bill_date = bill_dates
        .last()
        .map_or(snapshot, |&(_, d)| d.max(snapshot));
    let added_on = std::cell::RefCell::new(added_on);
    let skip_interest_rule_by_period = std::cell::RefCell::new(skip_interest_rule_by_period);
    let skip_agreed_on = std::cell::RefCell::new(skip_agreed_on);
    let waived_skip_intervals = std::cell::RefCell::new(waived_skip_intervals);
    let at_end_skip_intervals = std::cell::RefCell::new(at_end_skip_intervals);
    // Day of the last new agreement so far and the number of bills it kept (#191).
    let last_agreement: std::cell::Cell<Option<(Ymd, usize)>> = std::cell::Cell::new(None);
    let advance_payments = std::cell::RefCell::new(advance_payments);
    // #194: Apply the payment in force after advances up to `up_to`, unless a new agreement came on or after it.
    let take_advance_payment = |up_to: Ymd, pmt: &mut i64| {
        let mut waiting = advance_payments.borrow_mut();
        while let Some(e) = waiting.first_entry().filter(|e| *e.key() <= up_to) {
            let (d, p) = e.remove_entry();
            if last_agreement.get().is_none_or(|(a, _)| d > a) {
                *pmt = p;
            }
        }
    };
    // The last due date; a new agreement can move it (#191).
    let last_due_cell: std::cell::Cell<Option<Ymd>> = std::cell::Cell::new(bill_dates.last().map(|&(_, d)| d));
    let skipped_set = std::cell::RefCell::new(skipped_set);
    let skipped_month_int = std::cell::RefCell::new(skipped_month_int);
    // Exact-date principal moves (`SET_ASIDE`, `ADD_TO_PRINCIPAL`, #114) that split the period by days.
    let principal_moves: std::cell::RefCell<Vec<(Ymd, i64)>> = std::cell::RefCell::new(Vec::new());
    // Non-rebuilt AMORTIZED forward cash refund principal moves: kept beside `b.opening_balance_cents` until rebuild (#147).
    let amort_refund_moves: std::cell::RefCell<Vec<(Ymd, i64)>> = std::cell::RefCell::new(Vec::new());
    let amort_int_credit_spilled_dates: std::cell::RefCell<HashSet<Ymd>> =
        std::cell::RefCell::new(HashSet::new());
    // AMORTIZED: principal paid ahead since the last rebuild. The bills already listed keep their interest; a rebuild
    // turns these into `principal_moves`, so the month is charged on the higher balance up to the day it was paid.
    let amort_paid_ahead: std::cell::RefCell<Vec<(Ymd, i64)>> = std::cell::RefCell::new(Vec::new());
    let skip_rule_of_pno = |period: u32| {
        skip_interest_rule_by_period
            .borrow()
            .get(&period)
            .copied()
            .unwrap_or(SkipInterestRule::NextPayments)
    };
    // Interest-only bills are written again from the real balance (#97, #131). What each one asks: its own month, the skipped
    // months right before it (`NEXT_BILL`, `NEXT_PAYMENTS`), less interest that was added to the principal, set aside or
    // forgiven. Bills closed by `RE_AGE` or `MODIFY` stay closed. `skipped_month_int` holds each month's own interest.
    let io_taken_off: std::cell::RefCell<HashMap<u32, i64>> = std::cell::RefCell::new(HashMap::new());
    let io_closed: std::cell::RefCell<HashSet<u32>> = std::cell::RefCell::new(HashSet::new());
    let io_end = std::cell::Cell::new(onboarding_unpaid_count + active_io_periods as usize);
    // Returns (what bill `bi` asks, skipped interest still waiting after it).
    let io_asks = |bi: usize, b_list: &[ServicingBill], io_flags: &[bool]| -> (i64, i64) {
        let own = skipped_month_int.borrow();
        let off = io_taken_off.borrow();
        let closed = io_closed.borrow();
        let (mut asked, mut waiting) = (0i64, opening_next_bill_int);
        for (i, b) in b_list
            .iter()
            .enumerate()
            .take(bi.saturating_add(1))
            .skip(onboarding_unpaid_count)
        {
            let no = b.bill_no;
            asked = 0;
            if !io_flags.get(i).copied().unwrap_or(false) {
                waiting = 0;
            } else if skipped_set.borrow().contains(&no) {
                if matches!(skip_rule_of_pno(no), SkipInterestRule::NextBill | SkipInterestRule::NextPayments) {
                    waiting += own.get(i).copied().unwrap_or(0);
                }
            } else {
                let need = own.get(i).copied().unwrap_or(0) + waiting - off.get(&no).copied().unwrap_or(0);
                asked = need.max(0);
                waiting = if closed.contains(&no) { 0 } else { need.min(0) };
            }
        }
        (asked, waiting)
    };
    // Interest that left the loan on `on` without being paid: `due` also lowers interest-only bills already due, the rest
    // comes off the next one.
    let io_take_off = |on: Ymd, cents: i64, due: bool, b_list: &mut [ServicingBill], bd_list: &[(Ymd, Ymd)]| {
        let mut left = cents;
        for (i, b) in b_list.iter_mut().enumerate() {
            if left <= 0 {
                break;
            }
            let is_io = i >= onboarding_unpaid_count && i < io_end.get();
            if bd_list[i].1 <= on {
                let take = left
                    .min((b.scheduled_interest_cents - b.paid_interest_cents).max(0))
                    .min(b.remaining_due_cents);
                if due && is_io && take > 0 {
                    b.scheduled_interest_cents -= take;
                    b.total_due_cents -= take;
                    b.remaining_due_cents -= take;
                    if b.remaining_due_cents == 0 {
                        b.days_past_due = 0;
                        b.status = "PAID".into();
                    }
                    *io_taken_off.borrow_mut().entry(b.bill_no).or_insert(0) += take;
                    left -= take;
                }
            } else if !skipped_set.borrow().contains(&b.bill_no) {
                if is_io {
                    *io_taken_off.borrow_mut().entry(b.bill_no).or_insert(0) += left;
                }
                break;
            }
        }
    };
    let sm_pair_cell = std::cell::Cell::new(active_sm_pair);
    let active_freq_cell = std::cell::Cell::new(input.payment_frequency);
    let mut init_period_freqs = vec![input.payment_frequency; bills.len()];
    if let Some((as_of, pf)) = opening_parsed
        .as_ref()
        .and_then(|po| po.op.current_period_payment_frequency.map(|pf| (po.as_of, pf)))
    {
        if let Some((fi, _)) = bill_dates.iter().enumerate().find(|&(_, &(_, d))| d > as_of) {
            init_period_freqs[fi] = pf;
        }
    }
    let period_freqs_cell = std::cell::RefCell::new(init_period_freqs);
    let period_sm_pairs_cell = std::cell::RefCell::new(period_sm_pairs);
    let overridden_bill_dates = std::cell::RefCell::new(overridden_bill_dates_init);
    let bal_mods_as_of_snapshot: Vec<(Ymd, i64)> = bal_mods
        .iter()
        .copied()
        .filter(|(d, _)| *d <= snapshot)
        .collect();

    #[derive(Clone, Debug)]
    struct LiveRecalcBatch {
        ev_date: Ymd,
        first_due_override: Option<Ymd>,
        recalc_payment: bool,
        scra_reduction: Option<(i64, i64, Option<Ymd>)>, // (old_rate_m, new_rate_m, until_opt)
    }
    let mut live_recalc_map: HashMap<Ymd, LiveRecalcBatch> = HashMap::new();
    fn ensure_batch(map: &mut HashMap<Ymd, LiveRecalcBatch>, d: Ymd) -> &mut LiveRecalcBatch {
        map.entry(d).or_insert(LiveRecalcBatch {
            ev_date: d,
            first_due_override: None,
            recalc_payment: false,
            scra_reduction: None,
        })
    }
    for &(t_eff, t_rule, _, t_fd) in &term_recalc_after {
        if t_eff <= last_bill_date {
            let b = ensure_batch(&mut live_recalc_map, t_eff);
            if t_rule == TermChangePaymentRule::Recalculate {
                b.recalc_payment = true;
            }
            if t_fd.is_some() {
                b.first_due_override = t_fd;
            }
        }
    }
    for &(d, _, _, rule) in &rate_timeline.permanent {
        // Per #106: if a permanent rate starts during a temporary rate, it takes effect when the temp ends.
        let eff_d = rate_timeline.contract_rate_at(d).1.unwrap_or(d);
        if eff_d <= last_bill_date {
            match rule {
                RateChangePaymentRule::Recalculate => {
                    let b = ensure_batch(&mut live_recalc_map, eff_d);
                    b.recalc_payment = true;
                    if eff_d == d {
                        if let Some(&fd) = rate_first_due_by_eff.get(&d) {
                            b.first_due_override = Some(fd);
                        }
                    }
                }
                RateChangePaymentRule::ReduceByInterestSaved => {
                    let prev_d = eff_d.add_days(-1);
                    let old_r = rate_timeline.contract_rate_at(prev_d).0;
                    let new_r = rate_timeline.contract_rate_at(eff_d).0;
                    let b = ensure_batch(&mut live_recalc_map, eff_d);
                    b.scra_reduction = Some((old_r, new_r, None));
                }
                RateChangePaymentRule::Keep => {}
            }
        }
    }
    for &(d, u, _, rule) in &rate_timeline.temporary {
        if d <= last_bill_date {
            match rule {
                RateChangePaymentRule::Recalculate => {
                    if !payment_follows(d) {
                        let b = ensure_batch(&mut live_recalc_map, d);
                        b.recalc_payment = true;
                        if let Some(&fd) = rate_first_due_by_eff.get(&d) {
                            b.first_due_override = Some(fd);
                        }
                    }
                }
                RateChangePaymentRule::ReduceByInterestSaved => {
                    if !payment_follows(d) {
                        let prev_d = d.add_days(-1);
                        let old_r = rate_timeline.contract_rate_at(prev_d).0;
                        let new_r = rate_timeline.contract_rate_at(d).0;
                        let b = ensure_batch(&mut live_recalc_map, d);
                        b.scra_reduction = Some((old_r, new_r, Some(u)));
                    }
                }
                RateChangePaymentRule::Keep => {}
            }
        }
        if u <= last_bill_date {
            match rule {
                RateChangePaymentRule::Recalculate | RateChangePaymentRule::ReduceByInterestSaved => {
                    let b = ensure_batch(&mut live_recalc_map, u);
                    b.recalc_payment = true;
                }
                RateChangePaymentRule::Keep => {}
            }
        }
    }
    // Issue #97: optional recalculation when interest-only period ends
    if input.recalculate_after_interest_only
        && active_io_periods > 0
        && onboarding_unpaid_count + (active_io_periods as usize) < bill_dates.len()
    {
        let io_end_due = bill_dates[onboarding_unpaid_count + (active_io_periods as usize) - 1].1;
        if io_end_due <= last_bill_date {
            let b = ensure_batch(&mut live_recalc_map, io_end_due);
            b.recalc_payment = true;
        }
    }
    // Issue #98: Any RE_AGE(moveMissedToEnd) also triggers a clean tail rebuild on its date so the old last bill
    // doesn't hold a premature remainder (and composes cleanly with same-day RATE/TERM/PAYMENT/SET_ASIDE/ADD_TO_PRINCIPAL)!
    for &(re_d, _, move_to_end) in &re_age_events {
        if move_to_end && re_d <= snapshot {
            ensure_batch(&mut live_recalc_map, re_d);
        }
    }
    // Issue #114: SET_ASIDE, ADD_TO_PRINCIPAL, and FORGIVE change what is owed, so future bills
    // keep their scheduled payment amount and the final bill absorbs the exact balance delta.
    for d in set_aside_events
        .iter()
        .map(|e| e.eff)
        .chain(add_to_principal_events.iter().map(|e| e.eff))
        .chain(
            forgive_events
                .iter()
                .filter(|e| e.2 > 0 || (e.3 > 0 && input.billing_model != BillingModel::Amortized))
                .map(|e| e.0),
        )
    {
        if d <= snapshot {
            ensure_batch(&mut live_recalc_map, d);
        }
    }
    if input.billing_model == BillingModel::Amortized && input.interest_adjustment_credit_to_principal {
        for &(d, _, adj) in &parsed_int_adjs {
            if adj.amount_cents < 0 && d <= snapshot {
                ensure_batch(&mut live_recalc_map, d);
            }
        }
    }
    let mut live_recalc_batches: Vec<LiveRecalcBatch> = live_recalc_map.into_values().collect();
    live_recalc_batches.sort_by_key(|b| b.ev_date);

    let mut active_regular_pmt = initial_pmt;
    let mut set_aside_cents = opening_set_aside_cents;
    let mut total_capitalized_principal_cents = 0i64;
    let mut total_set_aside_from_principal_cents = 0i64;
    let mut total_set_aside_from_interest_cents = 0i64;
    let mut modifications_records: Vec<ServicingModificationRecord> = Vec::new();

    #[derive(Clone, Copy)]
    struct LiveRecalcContext {
        real_principal: i64,
        /// `(cursor_date, unpaid_interest, at_end_deferred_interest)` for DSI/MOB, `None` for AMORTIZED.
        interest_to: Option<(Ymd, i64, i64)>,
        /// Index into `bal_mods_as_of_snapshot` already included in `real_principal`.
        bal_mods_applied: usize,
        cur_set_aside: i64,
        /// Unpaid active dated fees as of `snapshot` that future AMORTIZED payments will pay before principal (#123).
        future_unpaid_dated_fees: i64,
        /// Unpaid opening interest as of `snapshot` that future AMORTIZED payments will pay before billed principal (#138).
        future_opening_int: i64,
        /// Unapplied interest credit as of `snapshot` that future AMORTIZED payments will shift from interest to principal (#138).
        future_int_credit: i64,
        /// Exact fractional-cent carry at `interest_to.0` for DSI tail rebuilds (#196 Small #4).
        dsi_carry: Option<DsiExactCarry>,
    }

    let mut init_mob_forced_by_days: HashSet<u32> = HashSet::new();
    if input.billing_model == BillingModel::MonthlyOnBalance {
        if let Some(as_of) = opening_parsed
            .as_ref()
            .filter(|po| po.op.current_period_forced_by_days)
            .map(|po| po.as_of)
        {
            if let Some((fi, _)) = bill_dates.iter().enumerate().find(|&(_, &(_, d))| d > as_of) {
                init_mob_forced_by_days.insert(bills[fi].bill_no);
            }
        }
    }
    let mob_forced_by_days: std::cell::RefCell<HashSet<u32>> = std::cell::RefCell::new(init_mob_forced_by_days);
    let opening_deferred_int_cell = std::cell::Cell::new(opening_deferred_int);
    let opening_charged_through_cell = std::cell::Cell::new(opening_charged_through);
    // Shared tail-rebuilder (#82, #96, #98, #105, #107, #111, #114, #117): runs either as a read-only `trial`
    // (to solve for the exact level payment using only information known on `ev_date`) or commits the updated tail bills.
    #[allow(clippy::too_many_arguments)]
    let reclass_paid_ahead_cell = std::cell::Cell::new(false);
    let run_tail_bills = |ev_date: Ymd,
                          first_fut: usize,
                          known_len: usize,
                          recalc_bal: i64,
                          ledger: Option<(Ymd, i64, i64)>,
                          initial_carry: Option<DsiExactCarry>,
                          bal_mods_applied: usize,
                          cur_set_aside: i64,
                          base_pmt: i64,
                          scra_opt: Option<(i64, i64, Ymd, Option<Ymd>)>,
                          replaced_pmts: &[Ymd],
                          rates_known: &[(Ymd, i64)],
                          trial: bool,
                          rebuild_paid_future: bool,
                          b_list: &mut [ServicingBill],
                          bd_list: &[(Ymd, Ymd)],
                          dc_list: &mut [i64],
                          nb_list: &mut [i64],
                          ae_list: &mut [i64],
                          pa_list: &[u8],
                          io_flags: &[bool]|
     -> Result<(i64, i64), String> {
        if first_fut >= b_list.len() || (trial && first_fut >= known_len) {
            return Ok((0, recalc_bal));
        }
        let mut sim_bal = recalc_bal;
        let mut sim_sa = cur_set_aside;
        let mut cur_pmt = base_pmt;
        let mut sim_carry = if ledger.is_some() && input.billing_model == BillingModel::DailySimpleInterest {
            initial_carry
        } else {
            None
        };
        let (mut sim_prev_due, mut sim_deferred, first_idx) = match ledger {
            Some((d, owed, _)) => (
                d,
                owed,
                bd_list
                    .iter()
                    .position(|&(_, due)| due > d)
                    .unwrap_or(first_fut)
                    .min(first_fut),
            ),
            None => {
                let (prev_due, carried) = if first_fut > 0 {
                    (bd_list[first_fut - 1].1, dc_list[first_fut - 1])
                } else {
                    (opening_charged_through_cell.get().unwrap_or(schedule_start), opening_deferred_int_cell.get())
                };
                // The first bill of a new agreement (`MODIFY`) starts on the agreement day. The days before it are already in the
                // interest carried to it, so its own days must not start at the last due date again.
                let own_start = Ymd::parse(&b_list[first_fut].period_start).unwrap_or(prev_due);
                let from = if own_start > prev_due && own_start < bd_list[first_fut].1 { own_start } else { prev_due };
                (from, carried, first_fut)
            }
        };
        let last_idx = if trial { known_len - 1 } else { b_list.len() - 1 };
        let rates: &[(Ymd, i64)] = if trial { rates_known } else { &rate_overrides_m };
        let agreed = |period: u32| {
            !trial || skip_agreed_on.borrow().get(&period).is_none_or(|&d| d <= ev_date)
        };
        // Read waiting `AT_END` and `NEXT_BILL` interest strictly from the parallel carry vectors (#117)
        // to avoid double-counting across consecutive tail rebuilds!
        let mut sim_end: i64 = match ledger {
            Some((_, _, waiting)) => waiting,
            None if first_idx > 0 => ae_list.get(first_idx - 1).copied().unwrap_or(0),
            None => opening_at_end_int,
        };
        let mut sim_next: i64 = if first_idx > 0 {
            nb_list.get(first_idx - 1).copied().unwrap_or(0)
        } else {
            opening_next_bill_int
        };
        if let Some((d, _, _)) = ledger {
            sim_next = sim_next.min(sim_deferred.max(0));
            sim_deferred -= sim_next;
            let open: i64 = b_list
                .iter()
                .zip(bd_list.iter())
                .filter(|(_, &(_, due))| due <= d)
                .map(|(b, _)| b.remaining_due_cents)
                .sum();
            let to_int = open.min(sim_deferred.max(0));
            sim_deferred -= to_int;
            sim_bal = (sim_bal - (open - to_int)).max(0);
        }

        let mut bm_idx = bal_mods_applied;
        let bal_applied_cutoff = sim_prev_due;
        // #194: The day of an advance that still has to set the payment.
        let mut advance_day: Option<Ymd> = None;
        if !trial {
            while bm_idx < bal_mods_as_of_snapshot.len()
                && bal_mods_as_of_snapshot[bm_idx].0 <= sim_prev_due
            {
                let (md, amt) = bal_mods_as_of_snapshot[bm_idx];
                advance_day = Some(md);
                bm_idx += 1;
                sim_bal = checked_add_i64(sim_bal, amt, "recalcPreModBal")?.max(0);
            }
        }

        let mut last_bill_core = 0i64;
        let mut start_bal = recalc_bal;
        let mut start_bal_captured = false;
        for idx in first_idx..=last_idx {
            let due = bd_list[idx].1;
            let p_start = sim_prev_due;
            let anchor_d = pa_list.get(idx).copied().unwrap_or(effective_first_anchor);
            let period_freq = period_freqs_cell
                .borrow()
                .get(idx)
                .copied()
                .unwrap_or(active_freq_cell.get());
            let period_ppy = period_freq.periods_per_year_u32();
            let pf_use_anchor = matches!(
                period_freq,
                PaymentFrequency::Monthly | PaymentFrequency::SemiMonthly
            ) || input.convention == DayCountConvention::ActualActualIcma;
            let anchor_d_opt = if input.convention == DayCountConvention::Thirty360Us {
                if !pf_use_anchor {
                    Some(encode_us30_anchor(0, anchor_d >= 30))
                } else if idx == onboarding_unpaid_count {
                    Some(encode_us30_anchor(anchor_d, p1_clamp_31st(anchor_d)))
                } else if idx > onboarding_unpaid_count {
                    Some(encode_us30_anchor(
                        anchor_d,
                        us30_period_clamps_31st(bd_list[idx - 1].1, Some(due), anchor_d),
                    ))
                } else {
                    Some(encode_us30_anchor(anchor_d, anchor_d >= 30))
                }
            } else if pf_use_anchor {
                Some(anchor_d)
            } else {
                None
            };
            let period = b_list[idx].bill_no;
            let is_skipped = skipped_set.borrow().contains(&period) && idx < last_idx && agreed(period);
            let is_io = io_flags.get(idx).copied().unwrap_or(false) && idx < last_idx;
            let paid_ahead = idx < first_fut || (!rebuild_paid_future && b_list[idx].total_paid_cents > 0);
            if idx >= first_fut && !start_bal_captured && (!paid_ahead || ledger.is_some()) {
                start_bal = sim_bal;
                start_bal_captured = true;
            }
            if paid_ahead && ledger.is_none() {
                // Already had cash applied or precedes `first_fut` in AMORTIZED/behind mode: keep intact.
                if !trial {
                    while bm_idx < bal_mods_as_of_snapshot.len()
                        && bal_mods_as_of_snapshot[bm_idx].0 <= due
                    {
                        let (md, amt) = bal_mods_as_of_snapshot[bm_idx];
                        advance_day = Some(md);
                        bm_idx += 1;
                        sim_bal = checked_add_i64(sim_bal, amt, "recalcSkipModBal")?.max(0);
                    }
                }
                sim_bal = (sim_bal - b_list[idx].scheduled_principal_cents).max(0);
                sim_deferred = dc_list[idx];
                sim_next = nb_list[idx];
                sim_end = ae_list[idx];
                sim_prev_due = due;
                continue;
            }

            // Collect balance modifications falling inside `(p_start, due)` on commit pass (#105 Cause 5, #145 Small #2).
            // A mod dated on `due` rolls into the next bill (except on the final bill).
            let opening_before_mod = sim_bal;
            let mut mod_delta = 0i64;
            let mut period_mods: Vec<(Ymd, i64)> = Vec::new();
            if !trial {
                while bm_idx < bal_mods_as_of_snapshot.len()
                    && (bal_mods_as_of_snapshot[bm_idx].0 < due
                        || (idx == last_idx && bal_mods_as_of_snapshot[bm_idx].0 == due))
                {
                    let (md, amt) = bal_mods_as_of_snapshot[bm_idx];
                    bm_idx += 1;
                    mod_delta = checked_add_i64(mod_delta, amt, "recalcBalMod")?;
                    period_mods.push((md, amt));
                }
            }
            // Exact-date principal moves (`SET_ASIDE`, `ADD_TO_PRINCIPAL`) already reflected in `opening_before_mod` (#114).
            let mut moved_in_period: Vec<(Ymd, i64)> = principal_moves
                .borrow()
                .iter()
                .copied()
                .filter(|&(d, _)| d > p_start && d < due)
                .collect();
            if input.billing_model == BillingModel::Amortized {
                // So are the advances and reductions applied before this rebuild.
                moved_in_period.extend(
                    bal_mods_as_of_snapshot[..bal_mods_applied]
                        .iter()
                        .copied()
                        .filter(|&(d, _)| d > p_start && d < due),
                );
                moved_in_period.sort_by_key(|&(d, _)| d);
            }

            let p_accrued = if (sim_bal <= 0 && mod_delta <= 0 && moved_in_period.is_empty()) || due <= p_start {
                0
            } else if input.billing_model == BillingModel::MonthlyOnBalance {
                let (has_mid_split, eff_mob_base, eff_mob_rates) = if trial {
                    if mob_period_by_days_sched {
                        let tr: Vec<(Ymd, i64)> = rates
                            .iter()
                            .copied()
                            .filter(|&(rd, _)| rd > p_start && rd < due)
                            .collect();
                        let base = rates
                            .iter()
                            .rev()
                            .find(|&&(rd, _)| rd <= p_start)
                            .map(|&(_, r)| r)
                            .unwrap_or(effective_base_rate_m);
                        (!tr.is_empty(), base, tr)
                    } else {
                        mob_period_rate_plan(
                            &rate_timeline,
                            rates,
                            effective_base_rate_m,
                            p_start,
                            due,
                            false,
                            Some(ev_date),
                        )
                    }
                } else {
                    mob_period_rate_plan(
                        &rate_timeline,
                        rates,
                        effective_base_rate_m,
                        p_start,
                        due,
                        mob_period_by_days_sched,
                        None,
                    )
                };
                let is_whole_std = period_freq.is_whole_period(
                    p_start,
                    due,
                    anchor_d,
                    period_sm_pairs_cell.borrow().get(idx).copied().unwrap_or(sm_pair_cell.get()),
                );
                // A new agreement cut this period in two: the part from the agreement day on is counted by its days.
                let cut_by_agreement = mob_forced_by_days.borrow().contains(&b_list[idx].bill_no);
                let wps_tail = mob_whole_period_share_at(
                    p_start,
                    due,
                    p_start,
                    due,
                    period_freq,
                    anchor_d,
                    period_sm_pairs_cell.borrow().get(idx).copied().unwrap_or(sm_pair_cell.get()),
                    cut_by_agreement,
                    rate_timeline.has_suspension_in_cutoff(p_start, due, if trial { Some(ev_date) } else { None }),
                );
                if !moved_in_period.is_empty() || (!period_mods.is_empty() && mob_extra_by_days_sched) {
                    let moved_sum: i64 = moved_in_period.iter().map(|m| m.1).sum();
                    let mut all_segs: Vec<(Ymd, i64)> = moved_in_period.clone();
                    if mob_extra_by_days_sched {
                        all_segs.extend(period_mods.iter().copied());
                        all_segs.sort_by_key(|&(d, _)| d);
                    }
                    let extra_mod_at_start: i64 = if !mob_extra_by_days_sched { mod_delta } else { 0 };
                    let mut seg_bal = (opening_before_mod - moved_sum + extra_mod_at_start).max(0);
                    let mut seg_cur = p_start;
                    let mut acc_tot = 0i64;
                    for (md, amt) in all_segs {
                        if md > seg_cur && seg_bal > 0 {
                            let (seg_i, _) = mob_accrue_across_rates_and_anchors(
                                seg_bal,
                                seg_cur,
                                md,
                                eff_mob_base,
                                &eff_mob_rates,
                                input.convention,
                                input.rounding_mode,
                                anchor_d_opt,
                                &anchor_schedule.borrow(),
                                period_ppy,
                                wps_tail,
                                None,
                                None,
                            )?;
                            acc_tot = checked_add_i64(acc_tot, seg_i, "recalcMobSegInt")?;
                            seg_cur = md;
                        }
                        seg_bal = checked_add_i64(seg_bal, amt, "recalcMobSegBal")?.max(0);
                    }
                    if due > seg_cur && seg_bal > 0 {
                        let (tail_i, _) = mob_accrue_across_rates_and_anchors(
                            seg_bal,
                            seg_cur,
                            due,
                            eff_mob_base,
                            &eff_mob_rates,
                            input.convention,
                            input.rounding_mode,
                            anchor_d_opt,
                            &anchor_schedule.borrow(),
                            period_ppy,
                            wps_tail,
                            None,
                            None,
                        )?;
                        acc_tot = checked_add_i64(acc_tot, tail_i, "recalcMobSegInt")?;
                    }
                    acc_tot
                } else {
                    let bal_at_due = checked_add_i64(opening_before_mod, mod_delta, "recalcMobBal")?.max(0);
                    if bal_at_due <= 0 {
                        0
                    } else if has_mid_split || ((mob_period_by_days_sched || cut_by_agreement) && !is_whole_std) {
                        mob_accrue_across_rates_and_anchors(
                            bal_at_due,
                            p_start,
                            due,
                            eff_mob_base,
                            &eff_mob_rates,
                            input.convention,
                            input.rounding_mode,
                            anchor_d_opt,
                            &anchor_schedule.borrow(),
                            period_ppy,
                            wps_tail,
                            None,
                            None,
                        )?
                        .0
                    } else {
                        let num = (bal_at_due as i128)
                            .checked_mul(eff_mob_base as i128)
                            .ok_or_else(|| "Recalc MOB interest overflow".to_string())?;
                        let den = (period_ppy as i128) * 1_000_000i128;
                        i128_to_i64_checked(round_rational(num, den, input.rounding_mode), "recalcMobInt")?
                    }
                }
            } else {
                let split_opt = if input.billing_model == BillingModel::Amortized
                    && idx == onboarding_unpaid_count
                {
                    opening_parsed
                        .as_ref()
                        .and_then(|po| {
                            let sd = Ymd::parse(po.op.current_period_split_date.as_deref()?)?;
                            let pre = po.op.current_period_pre_split_interest_cents?;
                            Some((sd, pre, po.op.current_period_stub_principal_cents))
                        })
                        .filter(|&(sd, _, _)| sd >= p_start && sd <= due)
                } else {
                    None
                };
                if period_mods.is_empty() && moved_in_period.is_empty() && split_opt.is_none() {
                    accrue_across_rates_and_anchors_with_carry(
                        sim_bal,
                        p_start,
                        due,
                        effective_base_rate_m,
                        rates,
                        input.convention,
                        input.rounding_mode,
                        anchor_d_opt,
                        &anchor_schedule.borrow(),
                        period_ppy,
                        sim_carry.take(),
                        None,
                        None,
                    )?
                    .0
                } else {
                    let moved_sum: i64 = moved_in_period.iter().map(|m| m.1).sum();
                    let mut all_segs: Vec<(Ymd, i64)> = moved_in_period;
                    all_segs.extend(period_mods.iter().copied());
                    all_segs.sort_by_key(|&(d, _)| d);
                    let (mut seg_bal, mut seg_cur, mut acc_tot) =
                        if let Some((sd, pre_int, sp_opt)) = split_opt {
                            let sb0 = sp_opt.unwrap_or_else(|| (opening_before_mod - moved_sum).max(0));
                            all_segs.retain(|&(d, _)| d >= sd);
                            (sb0, sd, pre_int)
                        } else {
                            ((opening_before_mod - moved_sum).max(0), p_start, 0i64)
                        };
                    for (md, amt) in all_segs {
                        if md > seg_cur && seg_bal > 0 {
                            let (seg_i, _, _) = accrue_across_rates_and_anchors_with_carry(
                                seg_bal,
                                seg_cur,
                                md,
                                effective_base_rate_m,
                                rates,
                                input.convention,
                                input.rounding_mode,
                                anchor_d_opt,
                                &anchor_schedule.borrow(),
                                period_ppy,
                                sim_carry.take(),
                                None,
                                None,
                            )?;
                            acc_tot = checked_add_i64(acc_tot, seg_i, "recalcModSegInt")?;
                            seg_cur = md;
                        }
                        seg_bal = checked_add_i64(seg_bal, amt, "recalcModSegBal")?.max(0);
                    }
                    if due > seg_cur && seg_bal > 0 {
                        let (tail_i, _, _) = accrue_across_rates_and_anchors_with_carry(
                            seg_bal,
                            seg_cur,
                            due,
                            effective_base_rate_m,
                            rates,
                            input.convention,
                            input.rounding_mode,
                            anchor_d_opt,
                            &anchor_schedule.borrow(),
                            period_ppy,
                            sim_carry.take(),
                            None,
                            None,
                        )?;
                        acc_tot = checked_add_i64(acc_tot, tail_i, "recalcModSegInt")?;
                    }
                    acc_tot
                }
            };

            if mod_delta != 0 {
                sim_bal = checked_add_i64(opening_before_mod, mod_delta, "recalcOpeningBal")?.max(0);
                advance_day = period_mods.last().map(|m| m.0);
            }
            if let Some(md) = advance_day.take() {
                if !trial && input.contract_payment_cents.is_none() && idx < last_idx {
                    let added_after = added_on.borrow().iter().filter(|&&d| d > md).count();
                    let known = b_list.len().saturating_sub(added_after);
                    if known > idx {
                        let rem_after_mod = (idx..known)
                            .filter(|&k| {
                                let no = b_list[k].bill_no;
                                k + 1 == known
                                    || (b_list[k].total_paid_cents == 0
                                        && !io_flags.get(k).copied().unwrap_or(false)
                                        && !(skipped_set.borrow().contains(&no)
                                            && skip_agreed_on.borrow().get(&no).is_none_or(|&d| d <= md)))
                            })
                            .count() as u32;
                        let r_mod = rate_timeline.contract_rate_at(md).0;
                        if sim_bal > 0 && rem_after_mod > 0 {
                            let cur_freq = active_freq_cell.get();
                            let amort_p = (sim_bal - balloon_cents).max(0);
                            let base_p = periodic_level_payment_cents_exact(amort_p, r_mod, rem_after_mod, cur_freq);
                            let bal_i = if balloon_cents > 0 && r_mod > 0 {
                                ((balloon_cents as f64) * (r_mod as f64) / 1_000_000.0 / cur_freq.periods_per_year())
                                    .round() as i64
                            } else {
                                0
                            };
                            cur_pmt = base_p.saturating_add(bal_i);
                            advance_payments.borrow_mut().insert(md, cur_pmt);
                        }
                    }
                }
            }

            if paid_ahead {
                // In PER_PAYMENT DSI, a bill with $0 remaining (paid early or cleared by RE_AGE)
                // triggers no payment on `due`, so accrual MUST stay unsplit across `due` (#98).
                if b_list[idx].remaining_due_cents == 0
                    && !is_skipped
                    && input.billing_model == BillingModel::DailySimpleInterest
                    && input.interest_rounding_rule == DsiInterestRoundingRule::PerPayment
                {
                    if mod_delta != 0 {
                        sim_bal = checked_add_i64(opening_before_mod, mod_delta, "recalcSkipPaidBal")?.max(0);
                    }
                    sim_deferred = checked_add_i64(sim_deferred, std::mem::take(&mut sim_next), "recalcDeferred")?;
                    continue;
                }
                // In ledger mode, nothing (or only the remaining due) comes in on this date.
                if is_skipped {
                    let stub_in_deferred = if ledger.is_some()
                        && idx == first_idx
                        && Ymd::parse(&b_list[idx].period_start).is_some_and(|ps| p_start > ps)
                    {
                        let prior_deferred = if idx > 0 {
                            dc_list.get(idx - 1).copied().unwrap_or(0)
                        } else {
                            opening_deferred_int_cell.get()
                        };
                        let raw_stub = (sim_deferred - prior_deferred).max(0);
                        // #203: After a MODIFY hand-over, pre-MODIFY kept interest in opening.unpaidInterestCents
                        // is NOT part of the skipped open period.
                        if idx == 0 {
                            if let Some(po) = opening_parsed.as_ref() {
                                if let Some(cur_own) = po.op.current_period_unpaid_interest_cents {
                                    raw_stub.min(cur_own)
                                } else if input.billing_model == BillingModel::MonthlyOnBalance
                                    && po.op.current_period_split_date.as_deref().and_then(Ymd::parse)
                                        == Ymd::parse(&b_list[idx].period_start)
                                {
                                    po.op.current_period_pre_split_interest_cents.unwrap_or(0).min(raw_stub)
                                } else {
                                    raw_stub
                                }
                            } else {
                                raw_stub
                            }
                        } else {
                            raw_stub
                        }
                    } else {
                        0
                    };
                    sim_deferred = checked_sub_i64(sim_deferred, stub_in_deferred, "recalcSkipStub")?;
                    let skip_int = checked_add_i64(p_accrued, stub_in_deferred, "recalcSkipInt")?;
                    if !trial {
                        if let Some(kept) = skipped_month_int.borrow_mut().get_mut(idx) {
                            *kept = skip_int;
                        }
                    }
                    match skip_rule_of_pno(period) {
                        SkipInterestRule::Waived => {}
                        SkipInterestRule::AtEnd => {
                            sim_end = checked_add_i64(sim_end, skip_int, "recalcAtEnd")?;
                        }
                        SkipInterestRule::NextBill => {
                            sim_next = checked_add_i64(sim_next, skip_int, "recalcNextBill")?;
                        }
                        SkipInterestRule::NextPayments => {
                            sim_deferred = checked_add_i64(sim_deferred, skip_int, "recalcDeferred")?;
                        }
                    }
                } else {
                    sim_deferred = checked_add_i64(
                        checked_add_i64(sim_deferred, p_accrued, "recalcDeferred")?,
                        std::mem::take(&mut sim_next),
                        "recalcDeferred",
                    )?;
                }
                let left = b_list[idx].remaining_due_cents;
                let to_int = left.min(sim_deferred.max(0));
                sim_deferred -= to_int;
                sim_bal = (sim_bal - (left - to_int)).max(0);
                sim_prev_due = sim_prev_due.max(due);
                continue;
            }

            let mut dated_pmt_ov: Option<i64> = None;
            for (_, c_eff, fd, ld, p_cents) in &dated_payment_changes {
                if due >= *c_eff
                    && last_agreement.get().is_none_or(|(a, _)| *c_eff > a)
                    && due >= *fd
                    && ld.is_none_or(|l| due <= l)
                    && (!trial || *c_eff <= ev_date)
                    && (ld.is_some() || !replaced_pmts.iter().any(|&d| *c_eff < d))
                {
                    dated_pmt_ov = Some(*p_cents);
                }
            }

            let mut on_top = 0i64;
            let mut sa_on_last = 0i64;
            let (si, sp, p_ib_used) = if is_skipped {
                let stub_in_deferred = if ledger.is_some()
                    && idx == first_idx
                    && Ymd::parse(&b_list[idx].period_start).is_some_and(|ps| p_start > ps)
                {
                    let prior_deferred = if idx > 0 {
                        dc_list.get(idx - 1).copied().unwrap_or(0)
                    } else {
                        opening_deferred_int_cell.get()
                    };
                    let raw_stub = (sim_deferred - prior_deferred).max(0);
                    // #203: After a MODIFY hand-over, pre-MODIFY kept interest in opening.unpaidInterestCents
                    // is NOT part of the skipped open period.
                    if idx == 0 {
                        if let Some(po) = opening_parsed.as_ref() {
                            if let Some(cur_own) = po.op.current_period_unpaid_interest_cents {
                                raw_stub.min(cur_own)
                            } else if input.billing_model == BillingModel::MonthlyOnBalance
                                && po.op.current_period_split_date.as_deref().and_then(Ymd::parse)
                                    == Ymd::parse(&b_list[idx].period_start)
                            {
                                po.op.current_period_pre_split_interest_cents.unwrap_or(0).min(raw_stub)
                            } else {
                                raw_stub
                            }
                        } else {
                            raw_stub
                        }
                    } else {
                        raw_stub
                    }
                } else {
                    0
                };
                sim_deferred = checked_sub_i64(sim_deferred, stub_in_deferred, "recalcSkipStub")?;
                let skip_int = checked_add_i64(p_accrued, stub_in_deferred, "recalcSkipInt")?;
                if !trial {
                    if let Some(kept) = skipped_month_int.borrow_mut().get_mut(idx) {
                        *kept = skip_int;
                    }
                }
                match skip_rule_of_pno(period) {
                    SkipInterestRule::Waived => {}
                    SkipInterestRule::AtEnd => {
                        sim_end = checked_add_i64(sim_end, skip_int, "recalcAtEnd")?;
                    }
                    SkipInterestRule::NextBill => {
                        sim_next = checked_add_i64(sim_next, skip_int, "recalcNextBill")?;
                    }
                    SkipInterestRule::NextPayments => {
                        sim_deferred = checked_add_i64(sim_deferred, skip_int, "recalcDeferred")?;
                    }
                }
                (0, 0, 0)
            } else {
                on_top = std::mem::take(&mut sim_next);
                if idx == last_idx {
                    on_top = checked_add_i64(on_top, std::mem::take(&mut sim_end), "recalcSchedInt")?;
                }
                let tot_i = checked_add_i64(
                    checked_add_i64(p_accrued, sim_deferred, "recalcSchedInt")?.max(0),
                    on_top,
                    "recalcSchedInt",
                )?;
                if idx == last_idx {
                    sim_deferred = 0;
                    sa_on_last = sim_sa;
                    let total_p = checked_add_i64(sim_bal, sim_sa, "recalcFinalPrin")?;
                    let ib_used = sim_bal;
                    sim_sa = 0;
                    (tot_i, total_p, ib_used)
                } else if is_io {
                    sim_deferred = 0;
                    (tot_i, 0, 0)
                } else {
                    let target_base = if let Some(ov_p) =
                        dated_pmt_ov.or_else(|| {
                            pay_override_map
                                .get(&period)
                                .copied()
                                .filter(|_| last_agreement.get().is_none_or(|(_, kept)| period as usize <= kept))
                        })
                    {
                        ov_p
                    } else if let Some((old_rate_m, new_rate_m, scra_ev_date, scra_until)) = scra_opt {
                        let scra_from = Ymd::parse(&b_list[idx].period_start)
                            .unwrap_or(p_start)
                            .max(scra_ev_date)
                            .min(due);
                        let scra_to = scra_until.map_or(due, |u| due.min(u));
                        let old_i = if sim_bal > 0 && scra_to > scra_from {
                            try_interest_cents_exact(
                                sim_bal,
                                old_rate_m,
                                scra_from,
                                scra_to,
                                input.convention,
                                input.rounding_mode,
                                anchor_d_opt,
                                ppy_u32,
                            )?
                        } else {
                            0
                        };
                        let new_i = if sim_bal > 0 && scra_to > scra_from {
                            try_interest_cents_exact(
                                sim_bal,
                                new_rate_m,
                                scra_from,
                                scra_to,
                                input.convention,
                                input.rounding_mode,
                                anchor_d_opt,
                                ppy_u32,
                            )?
                        } else {
                            0
                        };
                        let saved = (old_i - new_i).max(0);
                        (cur_pmt - saved).max(0)
                    } else {
                        cur_pmt
                    };
                    let target = checked_add_i64(target_base, on_top, "recalcTargetPayment")?;
                    let ib = tot_i.min(target);
                    sim_deferred = tot_i - ib;
                    let max_non_balloon = (sim_bal - balloon_cents).max(0);
                    let p_ib = (target - ib).min(max_non_balloon);
                    let p_sa = if sim_bal - p_ib == 0 && balloon_cents == 0 && sim_sa > 0 {
                        (target - ib - p_ib).max(0).min(sim_sa)
                    } else {
                        0
                    };
                    sim_sa -= p_sa;
                    // The bill that pays the last of the principal also takes waiting `AT_END` interest, up to the payment (#128).
                    let ib_end = if sim_bal == p_ib && balloon_cents == 0 && sim_sa == 0 {
                        (target - ib - p_ib - p_sa).max(0).min(sim_end)
                    } else {
                        0
                    };
                    sim_end -= ib_end;
                    (
                        checked_add_i64(ib, ib_end, "recalcIntPlusEnd")?,
                        checked_add_i64(p_ib, p_sa, "recalcPrinPlusSa")?,
                        p_ib,
                    )
                }
            };
            let closing = (sim_bal - p_ib_used).max(0);
            let inst_due = checked_add_i64(si, sp, "recalcTotalDue")?;
            if !trial {
                let td = if input.fees_count_toward_delinquency {
                    checked_add_i64(inst_due, b_list[idx].scheduled_fees_cents, "recalcTotalDue")?
                } else {
                    inst_due
                };
                let paid_for_due = if input.fees_count_toward_delinquency {
                    b_list[idx].total_paid_cents
                } else {
                    b_list[idx].paid_interest_cents + b_list[idx].paid_principal_cents
                };
                if rebuild_paid_future
                    && !reclass_paid_ahead_cell.get()
                    && b_list[idx].total_paid_cents > 0
                    && idx < last_idx
                    && (b_list[idx].paid_interest_cents > si
                        || b_list[idx].paid_principal_cents > sp
                        || paid_for_due > td)
                {
                    let extra_int = (p_accrued - b_list[idx].scheduled_interest_cents).max(0);
                    sim_next = checked_add_i64(sim_next, extra_int, "recalcRefundCarryInt")?;
                    nb_list[idx] = sim_next;
                    dc_list[idx] = sim_deferred;
                    ae_list[idx] = sim_end;
                    sim_bal = (sim_bal - b_list[idx].scheduled_principal_cents).max(0);
                    sim_prev_due = due;
                    continue;
                }
                let eff_r = rate_timeline.effective_rate_at(p_start);
                b_list[idx].annual_rate_bps = (eff_r + 50) / 100;
                b_list[idx].annual_rate_pct = (eff_r as f64) / 10_000.0;
                b_list[idx].opening_balance_cents = opening_before_mod;
                if mod_delta != 0 || due > bal_applied_cutoff {
                    b_list[idx].balance_mod_cents = mod_delta;
                }
                b_list[idx].scheduled_interest_cents = si;
                b_list[idx].scheduled_principal_cents = sp;
                b_list[idx].total_due_cents = td;
                b_list[idx].remaining_due_cents = (td - paid_for_due).max(0);
                b_list[idx].closing_balance_cents = closing;
                bill_period_accrued_by_due.borrow_mut().insert(due, p_accrued);
                dc_list[idx] = sim_deferred;
                nb_list[idx] = sim_next;
                ae_list[idx] = sim_end;
            }
            sim_bal = closing;
            sim_prev_due = due;
            last_bill_core = inst_due - on_top - sa_on_last;
        }
        Ok((last_bill_core - balloon_cents, start_bal))
    };

    let mut live_recalc_idx = 0usize;
    let mut live_recalc_occurred = false;
    #[allow(clippy::too_many_arguments)]
    let apply_one_recalc_batch = |batch: LiveRecalcBatch,
                                  applied_count: usize,
                                  rebuild_paid_future: bool,
                                  did_recalc: &mut bool,
                                  cur_reg_pmt: &mut i64,
                                  ctx: LiveRecalcContext,
                                  b_list: &mut [ServicingBill],
                                  bd_list: &[(Ymd, Ymd)],
                                  dc_list: &mut [i64],
                                  nb_list: &mut [i64],
                                  ae_list: &mut [i64],
                                  pa_list: &[u8],
                                  io_flags: &[bool]|
     -> Result<(), String> {
            let ev_date = batch.ev_date;
            // First future bill: honor optional explicit `firstDueDate` (#98), else strictly after `ev_date`!
            let first_fut_opt = if let Some(fd) = batch.first_due_override {
                bd_list.iter().position(|&(_, d)| d >= fd)
            } else {
                bd_list.iter().position(|&(_, d)| d > ev_date)
            };
            let Some(first_fut) = first_fut_opt else {
                return Ok(());
            };
            let first_fut_start = if first_fut > 0 {
                bd_list[first_fut - 1].1
            } else {
                opening_charged_through_cell.get().unwrap_or(schedule_start)
            };
            {
                let mut pm = principal_moves.borrow_mut();
                let mut apa = amort_paid_ahead.borrow_mut();
                if batch.first_due_override.is_some() {
                    let mut kept = Vec::new();
                    for (d, amt) in apa.drain(..) {
                        if d > first_fut_start {
                            pm.push((d, amt));
                        } else {
                            kept.push((d, amt));
                        }
                    }
                    *apa = kept;
                } else {
                    for (d, amt) in apa.drain(..) {
                        if d > first_fut_start {
                            pm.push((d, amt));
                        }
                    }
                }
            }
            // Up to date (or non-recalc / ADD_TO_PRINCIPAL rebuild, #114): start from real ledger principal,
            // cursor, and unpaid/at-end interest (#105). Behind (or AMORTIZED): start from schedule balance
            // with principal already paid on later bills added back.
            let from_ledger = !batch.recalc_payment
                || add_to_principal_events.iter().any(|e| e.eff == ev_date);
            let ledger = ctx.interest_to.filter(|&(to, _, _)| {
                from_ledger
                    || !b_list.iter().zip(bd_list.iter()).any(|(b, &(_, d))| {
                        (d < ev_date || (d > ev_date && d <= to)) && b.remaining_due_cents > 0
                    })
            });
            // Unpaid principal already billed on due bills (`d <= ev_date`) must NOT be double-counted (#68, #98)!
            // Simulate bill-level allocation in the loan's waterfall order so fees ahead of principal reduce `rem_p`
            // while fees behind principal (e.g. `["PRINCIPAL", "INTEREST", "FEES"]`) do not (#138), and carry forward
            // future unpaid dated fees (#123), opening interest, and unapplied interest credits (#138) in AMORTIZED.
            let lr_buckets: Vec<&str> = if input.allocation_strategy == AllocationStrategy::CustomOrder
                && !input.custom_waterfall.is_empty()
            {
                input.custom_waterfall.iter().map(|s| s.as_str()).collect()
            } else {
                vec!["FEES", "INTEREST", "PRINCIPAL"]
            };
            let mut fee_left = if ledger.is_none() && ev_date >= snapshot {
                ctx.future_unpaid_dated_fees
            } else {
                0
            };
            let mut open_int_left =
                if ledger.is_none() && ev_date >= snapshot && lr_buckets.contains(&"INTEREST") {
                    ctx.future_opening_int
                } else {
                    0
                };
            let mut int_credit_left = if ledger.is_none() && ev_date >= snapshot {
                ctx.future_int_credit
            } else {
                0
            };
            let mut unpaid_due_billed_prin = 0i64;
            for (i, b) in b_list.iter().enumerate() {
                if bd_list[i].1 <= ev_date && b.remaining_due_cents > 0 {
                    let mut rem = b.remaining_due_cents;
                    let pf_dated = rem.min(fee_left);
                    rem -= pf_dated;
                    fee_left -= pf_dated;
                    let pi_open = rem.min(open_int_left);
                    rem -= pi_open;
                    open_int_left -= pi_open;
                    let mut f_rem = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                    let mut i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                    let mut p_rem = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                    if int_credit_left > 0 {
                        let cr = int_credit_left.min(i_rem);
                        i_rem -= cr;
                        p_rem = checked_add_i64(p_rem, cr, "recalcIntCreditPrin")?;
                        int_credit_left -= cr;
                    }
                    let mut p_paid = 0i64;
                    for &bucket in &lr_buckets {
                        match bucket {
                            "FEES" => {
                                let pay = rem.min(f_rem);
                                rem -= pay;
                                f_rem -= pay;
                            }
                            "INTEREST" => {
                                let pay = rem.min(i_rem);
                                rem -= pay;
                                i_rem -= pay;
                            }
                            "PRINCIPAL" => {
                                let pay = rem.min(p_rem);
                                rem -= pay;
                                p_rem -= pay;
                                p_paid += pay;
                            }
                            _ => {}
                        }
                    }
                    unpaid_due_billed_prin =
                        checked_add_i64(unpaid_due_billed_prin, p_paid, "unpaidDueBilledPrin")?;
                }
            }
            let paid_ahead_prin: i64 = b_list
                .iter()
                .zip(bd_list.iter())
                .filter(|(_, &(_, d))| d > ev_date)
                .map(|(b, _)| b.paid_principal_cents)
                .sum();
            // The bills between `ev_date` and a later `firstDueDate` (#98, #125) are paid first: take their principal off.
            let billed_before_first: i64 = b_list
                .iter()
                .zip(bd_list.iter())
                .take(first_fut)
                .filter(|(_, &(_, d))| d > ev_date)
                .map(|(b, _)| b.scheduled_principal_cents)
                .sum();
            let recalc_bal = if ledger.is_some() {
                ctx.real_principal.max(0)
            } else {
                (ctx.real_principal - unpaid_due_billed_prin + paid_ahead_prin - billed_before_first).max(0)
            };
            {
                let mut arm = amort_refund_moves.borrow_mut();
                if input.billing_model == BillingModel::Amortized && ledger.is_none() && !arm.is_empty() {
                    let p_start_fut = if first_fut > 0 {
                        bd_list[first_fut - 1].1
                    } else {
                        opening_charged_through_cell.get().unwrap_or(schedule_start)
                    };
                    let due_fut = bd_list[first_fut].1;
                    let mut drop_budget = (b_list[first_fut].opening_balance_cents - recalc_bal).max(0);
                    for (md, amt) in arm.iter_mut() {
                        if *amt < 0 && *md > p_start_fut && *md < due_fut {
                            let take = (-*amt).min(drop_budget);
                            *amt = -take;
                            drop_budget -= take;
                        }
                    }
                    arm.retain(|&(_, amt)| amt != 0);
                }
                principal_moves.borrow_mut().append(&mut arm);
            }
            // Use only bills/skips/rates known on `ev_date` during the trial solve (#105, #111).
            let added_after = added_on.borrow().iter().filter(|&&d| d > ev_date).count();
            let known_len = b_list.len().saturating_sub(added_after);
            let full_indices: Vec<usize> = (first_fut..known_len)
                .filter(|&i| {
                    let b = &b_list[i];
                    let last = i + 1 == known_len;
                    (rebuild_paid_future || b.total_paid_cents == 0)
                        && (last || !io_flags.get(i).copied().unwrap_or(false))
                        && (last
                            || !skipped_set.borrow().contains(&b.bill_no)
                            || skip_agreed_on.borrow().get(&b.bill_no).is_some_and(|&d| d > ev_date))
                })
                .collect();
            let rem_terms = full_indices.len() as u32;
            let rate_now_contract = rate_timeline.contract_rate_at(ev_date).0;
            let rate_now_eff = rate_timeline.effective_rate_at(ev_date);
            let mut rates_known: Vec<(Ymd, i64)> = rate_overrides_m
                .iter()
                .copied()
                .filter(|&(d, _)| d < ev_date)
                .collect();
            rates_known.push((ev_date, rate_now_eff));

            // Earlier open-ended PAYMENT changes end when a later RECALCULATE sets a new payment (#111).
            let replaced_pmts: Vec<Ymd> = live_recalc_batches[..applied_count]
                .iter()
                .filter(|b| b.recalc_payment)
                .map(|b| b.ev_date)
                .collect();
            // Preserve an active SCRA reduction across subsequent non-recalc tail rebuilds (#112/#114).
            let reduction = match live_recalc_batches[..applied_count]
                .iter()
                .rev()
                .find(|b| b.recalc_payment || b.scra_reduction.is_some())
            {
                Some(b) => b.scra_reduction.map(|(o, n, u)| (o, n, b.ev_date, u)),
                None => rate_timeline
                    .temporary
                    .iter()
                    .rev()
                    .find(|&&(ce, cu, _, rule)| {
                        rule == RateChangePaymentRule::ReduceByInterestSaved
                            && payment_follows(ce)
                            && ce <= ev_date
                            && ev_date < cu
                    })
                    .map(|&(ce, cu, _, _)| {
                        (
                            rate_timeline.contract_rate_at(ce.add_days(-1)).0,
                            rate_timeline.contract_rate_at(ce).0,
                            ce,
                            Some(cu),
                        )
                    }),
            };

            if batch.recalc_payment && rem_terms > 0 {
                let start_bal = run_tail_bills(
                    ev_date,
                    first_fut,
                    known_len,
                    recalc_bal,
                    ledger,
                    ctx.dsi_carry,
                    ctx.bal_mods_applied,
                    ctx.cur_set_aside,
                    0,
                    None,
                    &replaced_pmts,
                    &rates_known,
                    true,
                    rebuild_paid_future,
                    b_list,
                    bd_list,
                    dc_list,
                    nb_list,
                    ae_list,
                    pa_list,
                    io_flags,
                )?
                .1;
                let formula = calc_pmt_equal(start_bal, rate_now_contract, rem_terms);
                let mut new_pmt = formula;
                if rem_terms > 1 && start_bal > 0 && !rate_timeline.is_suspended_at(ev_date) {
                    let mut gap = |p: i64| -> Result<i64, String> {
                        Ok(run_tail_bills(
                            ev_date,
                            first_fut,
                            known_len,
                            recalc_bal,
                            ledger,
                            ctx.dsi_carry,
                            ctx.bal_mods_applied,
                            ctx.cur_set_aside,
                            p,
                            None,
                            &replaced_pmts,
                            &rates_known,
                            true,
                            rebuild_paid_future,
                            b_list,
                            bd_list,
                            dc_list,
                            nb_list,
                            ae_list,
                            pa_list,
                            io_flags,
                        )?
                        .0
                            - p)
                    };
                    if gap(formula)?.abs() > rem_terms as i64 {
                        let mut lo = 0i64;
                        let mut hi = start_bal.max(1).saturating_mul(2).min(MAX_MONETARY_CENTS);
                        while hi < MAX_MONETARY_CENTS && gap(hi)? > 0 {
                            hi = hi.saturating_mul(2).min(MAX_MONETARY_CENTS);
                        }
                        while hi - lo > 1 {
                            let mid = lo + (hi - lo) / 2;
                            if gap(mid)? > 0 {
                                lo = mid;
                            } else {
                                hi = mid;
                            }
                        }
                        new_pmt = if gap(lo)?.abs() < gap(hi)?.abs() { lo } else { hi };
                    }
                }
                *cur_reg_pmt = new_pmt;
            }
            let base_for_commit = *cur_reg_pmt;
            run_tail_bills(
                ev_date,
                first_fut,
                b_list.len(),
                recalc_bal,
                ledger,
                ctx.dsi_carry,
                ctx.bal_mods_applied,
                ctx.cur_set_aside,
                base_for_commit,
                reduction,
                &replaced_pmts,
                &rates_known,
                false,
                rebuild_paid_future,
                b_list,
                bd_list,
                dc_list,
                nb_list,
                ae_list,
                pa_list,
                io_flags,
            )?;
            *did_recalc = true;
            Ok(())
    };
    #[allow(clippy::too_many_arguments)]
    let apply_live_recalc_up_to = |cutoff: Ymd,
                                   strict_before: bool,
                                   lr_idx: &mut usize,
                                   did_recalc: &mut bool,
                                   cur_reg_pmt: &mut i64,
                                   ctx: LiveRecalcContext,
                                   b_list: &mut [ServicingBill],
                                   bd_list: &[(Ymd, Ymd)],
                                   dc_list: &mut [i64],
                                   nb_list: &mut [i64],
                                   ae_list: &mut [i64],
                                   pa_list: &[u8],
                                   io_flags: &[bool]|
     -> Result<(), String> {
        while *lr_idx < live_recalc_batches.len()
            && (if strict_before {
                live_recalc_batches[*lr_idx].ev_date < cutoff
            } else {
                live_recalc_batches[*lr_idx].ev_date <= cutoff
            })
        {
            let batch = live_recalc_batches[*lr_idx].clone();
            *lr_idx += 1;
            take_advance_payment(batch.ev_date, cur_reg_pmt);
            let has_credit_spill = input.billing_model == BillingModel::Amortized
                && amort_int_credit_spilled_dates.borrow().contains(&batch.ev_date);
            let has_other_amort_trigger = set_aside_events.iter().any(|e| e.eff == batch.ev_date)
                || add_to_principal_events.iter().any(|e| e.eff == batch.ev_date)
                || forgive_events.iter().any(|e| e.0 == batch.ev_date && e.2 > 0)
                || re_age_events.iter().any(|e| e.0 == batch.ev_date && e.2)
                || term_recalc_after.iter().any(|e| e.0 == batch.ev_date)
                || rate_timeline.permanent.iter().any(|&(d, _, _, _)| d == batch.ev_date)
                || rate_timeline.temporary.iter().any(|&(d, u, _, _)| d == batch.ev_date || u == batch.ev_date);
            if input.billing_model == BillingModel::Amortized
                && input.interest_adjustment_credit_to_principal
                && !batch.recalc_payment
                && batch.scra_reduction.is_none()
                && batch.first_due_override.is_none()
                && !has_credit_spill
                && !has_other_amort_trigger
            {
                continue;
            }
            let is_amort_prin_move = input.billing_model == BillingModel::Amortized
                && (set_aside_events.iter().any(|e| e.eff == batch.ev_date)
                    || add_to_principal_events.iter().any(|e| e.eff == batch.ev_date)
                    || forgive_events.iter().any(|e| e.0 == batch.ev_date && e.2 > 0)
                    || has_credit_spill
                    || !amort_paid_ahead.borrow().is_empty());
            if is_amort_prin_move {
                reclass_paid_ahead_cell.set(true);
            }
            let res = apply_one_recalc_batch(
                batch,
                *lr_idx,
                is_amort_prin_move,
                did_recalc,
                cur_reg_pmt,
                ctx,
                b_list,
                bd_list,
                dc_list,
                nb_list,
                ae_list,
                pa_list,
                io_flags,
            );
            reclass_paid_ahead_cell.set(false);
            res?;
        }
        take_advance_payment(if strict_before { cutoff.add_days(-1) } else { cutoff }, cur_reg_pmt);
        Ok(())
    };

    // Helper for chronological RE_AGE (#51, #85, #86, #98, #102): clear past-due status on missed bills due <= re_date,
    // emit warning if nothing was missed (#102), and when move_missed_to_end == true, append `moved_count` new due dates
    // (failing closed past 40-year limit #86!) so the same-day tail rebuild puts the remainder ONLY on the new final bill!
    let mut re_age_idx = 0usize;
    let apply_re_age_up_to = |cutoff: Ymd,
                              r_idx: &mut usize,
                              b_list: &mut Vec<ServicingBill>,
                              bd_list: &mut Vec<(Ymd, Ymd)>,
                              dc_list: &mut Vec<i64>,
                              nb_list: &mut Vec<i64>,
                              ae_list: &mut Vec<i64>,
                              pa_list: &mut Vec<u8>,
                              io_flags: &mut Vec<bool>,
                              warn_list: &mut Vec<ServicingWarning>,
                              post_anc: u8,
                              sm_pair: [u8; 2]|
     -> Result<(), String> {
        while *r_idx < re_age_events.len() && re_age_events[*r_idx].0 <= cutoff {
            let (re_date, re_id, move_to_end) = re_age_events[*r_idx].clone();
            *r_idx += 1;
            let mut moved_count = 0usize;
            let mut moved_int = 0i64;
            for (b, &(_, due_y)) in b_list.iter_mut().zip(bd_list.iter()) {
                if due_y <= re_date && b.remaining_due_cents > 0 {
                    if move_to_end {
                        let missed = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                        moved_int = checked_add_i64(moved_int, missed, "reAgedInterest")?;
                        b.scheduled_interest_cents = b.paid_interest_cents;
                        b.scheduled_principal_cents = b.paid_principal_cents;
                        b.total_due_cents = b.total_paid_cents;
                    }
                    b.remaining_due_cents = 0;
                    b.days_past_due = 0;
                    b.status = "PAID".into();
                    io_closed.borrow_mut().insert(b.bill_no);
                    moved_count += 1;
                }
            }
            // `AMORTIZED` keeps unpaid interest only in its bills, so the interest moved now waits for the last bill (#132).
            if input.billing_model == BillingModel::Amortized && moved_int > 0 {
                let from = bd_list.iter().rposition(|&(_, due_y)| due_y <= re_date).unwrap_or(0);
                for waiting in ae_list.iter_mut().skip(from) {
                    *waiting = checked_add_i64(*waiting, moved_int, "reAgedInterest")?;
                }
            }
            if moved_count == 0 {
                warn_list.push(ServicingWarning {
                    code: "RE_AGE_NOTHING_MISSED".into(),
                    id: Some(re_id.clone()),
                    date: Some(re_date.to_iso()),
                    message: format!(
                        "RE_AGE '{}' on {} found no past-due bills to clear.",
                        re_id, re_date
                    ),
                });
                continue;
            }
            if move_to_end {
                let new_total = b_list
                    .len()
                    .checked_add(moved_count)
                    .ok_or_else(|| "RE_AGE bill count overflow".to_string())?;
                if new_total > max_payments as usize {
                    return Err(format!(
                        "RE_AGE '{}' moving {} missed payments would reach {} payments, exceeding the {} payment limit for {:?}",
                        re_id, moved_count, new_total, max_payments, input.payment_frequency
                    ));
                }
                for _ in 0..moved_count {
                    let last_due = bd_list.last().map(|&(_, d)| d).unwrap_or(re_date);
                    let last_anc = pa_list.last().copied().unwrap_or(post_anc);
                    let last_freq = period_freqs_cell.borrow().last().copied().unwrap_or(active_freq_cell.get());
                    let next_d = next_due_date_after(
                        last_due,
                        last_freq,
                        last_anc,
                        sm_pair,
                    );
                    let open_d = if input.pre_bill_days > 0 {
                        let sh = next_d.add_days(-(input.pre_bill_days as i64));
                        if sh < last_due { last_due } else { sh }
                    } else {
                        next_d
                    };
                    let new_no = (b_list.len() + 1) as u32;
                    let last_rate_m = rate_timeline.effective_rate_at(last_due);
                    let prev_dc = dc_list.last().copied().unwrap_or(0);
                    let prev_nb = nb_list.last().copied().unwrap_or(0);
                    let prev_ae = ae_list.last().copied().unwrap_or(0);
                    bd_list.push((open_d, next_d));
                    dc_list.push(prev_dc);
                    nb_list.push(prev_nb);
                    ae_list.push(prev_ae);
                    pa_list.push(last_anc);
                    io_flags.push(false);
                    added_on.borrow_mut().push(re_date);
                    skipped_month_int.borrow_mut().push(0);
                    period_freqs_cell.borrow_mut().push(last_freq);
                    let last_pair = period_sm_pairs_cell.borrow().last().copied().unwrap_or(sm_pair_cell.get());
                    period_sm_pairs_cell.borrow_mut().push(last_pair);
                    b_list.push(ServicingBill {
                        bill_no: new_no,
                        period_start: last_due.to_iso(),
                        open_date: open_d.to_iso(),
                        due_date: next_d.to_iso(),
                        annual_rate_bps: (last_rate_m + 50) / 100,
                        annual_rate_pct: (last_rate_m as f64) / 10_000.0,
                        opening_balance_cents: 0,
                        balance_mod_cents: 0,
                        scheduled_interest_cents: 0,
                        scheduled_fees_cents: 0,
                        scheduled_principal_cents: 0,
                        total_due_cents: 0,
                        paid_interest_cents: 0,
                        paid_fees_cents: 0,
                        paid_principal_cents: 0,
                        total_paid_cents: 0,
                        remaining_due_cents: 0,
                        closing_balance_cents: 0,
                        status: "UPCOMING".into(),
                        days_past_due: 0,
                        split_payment: false,
                        payments: Vec::new(),
                        change_ids: vec![re_id.clone()],
                        late_fee_credit_cents: 0,
                    });
                }
            }
        }
        Ok(())
    };

    // #185: `MONTHLY_ON_BALANCE` remembers up to which day interest was already charged so a new
    // agreement (`MODIFY`, `FREQUENCY`) never charges that period a second time.
    let interest_charged_to = std::cell::Cell::new(schedule_start);
    // Helper for MODIFY change (#99): rebuilds the schedule from `firstDueDate` onward with one agreement!
    let mut modify_idx = 0usize;
    let modify_settled_cell: std::cell::RefCell<Vec<bool>> = std::cell::RefCell::new(vec![false; modify_events.len()]);
    let modify_phase_a_unpaid_int: std::cell::RefCell<Vec<Option<i64>>> = std::cell::RefCell::new(vec![None; modify_events.len()]);
    let settle_modify_phase_a = |mi: usize,
                                 prin: &mut i64,
                                 unpaid_int: &mut i64,
                                 at_end_int_opt: Option<&mut i64>,
                                 sa_cents: &mut i64,
                                 tot_forg: &mut i64,
                                 tot_cap_prin: &mut i64,
                                 tot_sa_from_prin: &mut i64,
                                 tot_sa_from_int: &mut i64|
     -> Result<bool, String> {
        if mi >= modify_events.len() || modify_settled_cell.borrow()[mi] {
            return Ok(false);
        }
        let mv = &modify_events[mi];
        modify_settled_cell.borrow_mut()[mi] = true;
        if let Some(ae) = at_end_int_opt {
            if *ae > 0 {
                *unpaid_int = checked_add_i64(*unpaid_int, *ae, "modifyWaitingAtEnd")?;
                *ae = 0;
            }
        }
        match mv.unpaid_interest {
            ModifyUnpaidInterestRule::Keep => {}
            ModifyUnpaidInterestRule::AddToPrincipal => {
                let cap_i = (*unpaid_int).max(0);
                if cap_i > 0 {
                    *prin = checked_add_i64(*prin, cap_i, "modifyCapitalizedPrincipal")?;
                    *tot_cap_prin = checked_add_i64(*tot_cap_prin, cap_i, "totalCapitalizedPrincipal")?;
                    *unpaid_int -= cap_i;
                }
            }
            ModifyUnpaidInterestRule::Forgive => {
                let forg_i = (*unpaid_int).max(0);
                if forg_i > 0 {
                    *tot_forg = checked_add_i64(*tot_forg, forg_i, "modifyForgivenInterest")?;
                    *unpaid_int -= forg_i;
                }
            }
        }
        if mv.set_aside_cents > 0 {
            let sa_p = mv.set_aside_cents.min(*prin);
            *prin -= sa_p;
            *sa_cents = checked_add_i64(*sa_cents, sa_p, "modifySetAside")?;
            *tot_sa_from_prin = checked_add_i64(*tot_sa_from_prin, sa_p, "totalSetAsideFromPrin")?;
            let rem_sa = mv.set_aside_cents - sa_p;
            if rem_sa > 0 && *unpaid_int > 0 {
                let sa_i = rem_sa.min(*unpaid_int);
                *unpaid_int -= sa_i;
                *sa_cents = checked_add_i64(*sa_cents, sa_i, "modifySetAside")?;
                *tot_sa_from_int = checked_add_i64(*tot_sa_from_int, sa_i, "totalSetAsideFromInt")?;
            }
        }
        modify_phase_a_unpaid_int.borrow_mut()[mi] = Some((*unpaid_int).max(0));
        // Keep `THIRTY_360_US` and `ACTUAL_ACTUAL_ICMA` anchor/frequency encoding synchronized
        // when Phase A runs before `apply_modify_up_to` (e.g. ahead of a forward refund, #190/#195/#205).
        if matches!(
            input.convention,
            DayCountConvention::Thirty360Us | DayCountConvention::ActualActualIcma
        ) {
            let mod_freq = active_freq_cell.get();
            let mod_use_anchor = matches!(
                mod_freq,
                PaymentFrequency::Monthly | PaymentFrequency::SemiMonthly
            );
            let mod_pair = PaymentFrequency::semi_monthly_pair_after(sm_pair_cell.get(), mv.first_due);
            let mod_anchor = mod_freq.month_end_due_day(input.convention, mv.first_due.day, mod_pair);
            let (c0, c1) = if input.convention == DayCountConvention::ActualActualIcma {
                let c = encode_icma_anchor(mod_anchor, is_364_freq(mod_freq));
                (c, c)
            } else {
                let c0 = if !mod_use_anchor {
                    encode_us30_anchor(0, mod_anchor >= 30)
                } else {
                    let before = code_before(mv.eff);
                    encode_us30_anchor(mod_anchor, us30_rest_clamps_31st(before, mv.eff, mv.first_due, mod_anchor))
                };
                let c1 = if !mod_use_anchor {
                    encode_us30_anchor(0, mod_anchor >= 30)
                } else {
                    encode_us30_anchor(mod_anchor, mod_anchor >= 30)
                };
                (c0, c1)
            };
            let mut asch = anchor_schedule.borrow_mut();
            asch.retain(|&(d, _)| d < mv.eff);
            asch.push((mv.eff, c0));
            if c1 != c0 {
                asch.push((mv.first_due, c1));
            }
        }
        Ok(true)
    };
    // #191: A new agreement ends what was agreed for the bills it replaces.
    let end_replaced_changes = |agreed: Ymd, kept: usize| {
        last_agreement.set(Some((agreed, kept)));
        added_on.borrow_mut().clear();
        skipped_set.borrow_mut().retain(|&no| no as usize <= kept);
        skip_interest_rule_by_period.borrow_mut().retain(|&no, _| no as usize <= kept);
        skip_agreed_on.borrow_mut().retain(|&no, _| no as usize <= kept);
        for months in [&waived_skip_intervals, &at_end_skip_intervals] {
            let mut months = months.borrow_mut();
            months.retain(|&(from, _)| from < agreed);
            for m in months.iter_mut() {
                m.1 = m.1.min(agreed);
            }
        }
    };
    // #191: Apply changes dated strictly after `agreed` (and before the next agreement) onto the new bills.
    #[allow(clippy::too_many_arguments)]
    let apply_later_changes = |agreed: Ymd,
                               kept: usize,
                               prin: i64,
                               owed: i64,
                               from: Ymd,
                               set_aside: i64,
                               pmt: i64,
                               b_list: &mut Vec<ServicingBill>,
                               bd_list: &mut Vec<(Ymd, Ymd)>,
                               dc_list: &mut Vec<i64>,
                               nb_list: &mut Vec<i64>,
                               ae_list: &mut Vec<i64>,
                               pa_list: &mut Vec<u8>,
                               io_flags: &mut Vec<bool>,
                               post_anc: &mut u8,
                               sm_pair: &mut [u8; 2]|
     -> Result<(), String> {
        let next_agreement = agreement_days.iter().copied().find(|&d| d > agreed);
        let changes: Vec<(Ymd, &ServicingChange)> = later_changes
            .iter()
            .copied()
            .filter(|&(d, _)| d > agreed && next_agreement.is_none_or(|n| d < n))
            .collect();
        let balance_changes = bal_mods_as_of_snapshot
            .iter()
            .any(|&(d, _)| d > agreed && next_agreement.is_none_or(|n| d < n));
        if (changes.is_empty() && !balance_changes) || bd_list.len() <= kept {
            return Ok(());
        }
        let freq = active_freq_cell.get();
        let max_bills = freq.max_payments() as usize;
        let first_start = Ymd::parse(&b_list[kept].period_start).unwrap_or(agreed);
        let mut dues: Vec<Ymd> = bd_list.iter().map(|&(_, d)| d).collect();
        let mut ids: Vec<Vec<String>> = b_list.iter().map(|b| b.change_ids.clone()).collect();
        let mut pairs_list: Vec<[u8; 2]> = period_sm_pairs_cell.borrow().clone();
        pairs_list.resize(dues.len(), *sm_pair);
        let add_bills = |n: u32,
                             id: &str,
                             on: Ymd,
                             anchor: u8,
                             pair: [u8; 2],
                             dues: &mut Vec<Ymd>,
                             ids: &mut Vec<Vec<String>>,
                             pa_list: &mut Vec<u8>,
                             pairs_list: &mut Vec<[u8; 2]>|
         -> Result<(), String> {
            if dues.len() + n as usize > max_bills {
                return Err(format!(
                    "'{}' adding {} payments would reach {} payments, exceeding the {} payment limit for {:?}",
                    id,
                    n,
                    dues.len() + n as usize,
                    max_bills,
                    freq
                ));
            }
            for _ in 0..n {
                let last = *dues.last().unwrap_or(&agreed);
                dues.push(next_due_date_after(last, freq, anchor, pair));
                ids.push(vec![id.to_string()]);
                pa_list.push(anchor);
                pairs_list.push(pair);
                added_on.borrow_mut().push(on);
            }
            Ok(())
        };
        for (on, change) in changes {
            match change {
                ServicingChange::Skip { id, due_date, interest, extend_term, .. } => {
                    let target = Ymd::parse(due_date).ok_or_else(|| format!("Invalid SKIP dueDate: {}", due_date))?;
                    let pos = dues
                        .iter()
                        .position(|&d| d == target)
                        .filter(|&p| p >= kept)
                        .ok_or_else(|| not_a_due_date("SKIP", id, target, &dues[kept..]))?;
                    let no = (pos + 1) as u32;
                    skipped_set.borrow_mut().insert(no);
                    skip_interest_rule_by_period.borrow_mut().insert(no, *interest);
                    skip_agreed_on.borrow_mut().insert(no, on);
                    ids[pos].push(id.clone());
                    if *extend_term {
                        add_bills(1, id, on, *post_anc, *sm_pair, &mut dues, &mut ids, pa_list, &mut pairs_list)?;
                    }
                }
                ServicingChange::DueDate { id, due_date, new_due_date, due_day, .. } => {
                    let target = Ymd::parse(due_date).ok_or_else(|| format!("Invalid DUE_DATE dueDate: {}", due_date))?;
                    let new_due =
                        Ymd::parse(new_due_date).ok_or_else(|| format!("Invalid DUE_DATE newDueDate: {}", new_due_date))?;
                    let pos = dues
                        .iter()
                        .position(|&d| d == target)
                        .filter(|&p| p >= kept)
                        .ok_or_else(|| not_a_due_date("DUE_DATE", id, target, &dues[kept..]))?;
                    let prev_d = if pos == kept { first_start.max(agreed) } else { dues[pos - 1] };
                    if new_due <= prev_d {
                        return Err(format!(
                            "DUE_DATE '{}' newDueDate {} must be strictly after previous period end {}",
                            id, new_due, prev_d
                        ));
                    }
                    let anchor = due_day.unwrap_or(new_due.day);
                    if freq == PaymentFrequency::SemiMonthly {
                        *sm_pair = PaymentFrequency::default_semi_monthly_pair(anchor);
                    }
                    *post_anc = freq.month_end_due_day(input.convention, anchor, *sm_pair);
                    move_due_dates(&mut dues, pos, new_due, freq, anchor, *sm_pair);
                    for (k, id_vec) in ids.iter_mut().enumerate().skip(pos) {
                        id_vec.push(id.clone());
                        // The month up to the moved date still counts from the old due day / pair, unless it moved to the end of February (#201, #210, #215).
                        if k > pos || moved_period_takes_new_due_day(input.convention, new_due) {
                            pa_list[k] = *post_anc;
                        }
                        if k > pos {
                            pairs_list[k] = *sm_pair;
                        }
                    }
                }
                ServicingChange::Term { id, add_payments, .. } => {
                    add_bills(*add_payments, id, on, *post_anc, *sm_pair, &mut dues, &mut ids, pa_list, &mut pairs_list)?;
                }
                ServicingChange::Payment { id, first_due_date, last_due_date, .. } => {
                    let first = Ymd::parse(first_due_date).unwrap_or(on).max(on);
                    let last = last_due_date.as_deref().and_then(Ymd::parse);
                    for (k, due) in dues.iter().enumerate().skip(kept) {
                        if *due >= first && last.is_none_or(|l| *due <= l) {
                            ids[k].push(id.clone());
                        }
                    }
                }
                _ => {}
            }
        }
        sm_pair_cell.set(*sm_pair);
        let template = b_list[kept].clone();
        b_list.truncate(kept);
        bd_list.truncate(kept);
        for list in [&mut *dc_list, &mut *nb_list, &mut *ae_list] {
            list.truncate(kept);
            list.resize(dues.len(), 0);
        }
        io_flags.truncate(kept);
        io_flags.resize(dues.len(), false);
        skipped_month_int.borrow_mut().resize(dues.len(), 0);
        period_freqs_cell.borrow_mut().resize(dues.len(), freq);
        pairs_list.resize(dues.len(), *sm_pair);
        *period_sm_pairs_cell.borrow_mut() = pairs_list;
        for (k, id_vec) in ids.into_iter().enumerate().skip(kept) {
            let due = dues[k];
            let start = if k == kept { first_start } else { dues[k - 1] };
            let open = if input.pre_bill_days > 0 {
                due.add_days(-(input.pre_bill_days as i64)).max(start)
            } else {
                due
            };
            bd_list.push((open, due));
            b_list.push(ServicingBill {
                bill_no: (k + 1) as u32,
                period_start: start.to_iso(),
                open_date: open.to_iso(),
                due_date: due.to_iso(),
                scheduled_interest_cents: 0,
                scheduled_principal_cents: 0,
                total_due_cents: 0,
                remaining_due_cents: 0,
                change_ids: id_vec,
                ..template.clone()
            });
            let rule = skip_rule_of_pno((k + 1) as u32);
            if skipped_set.borrow().contains(&((k + 1) as u32)) && k + 1 < dues.len() {
                match rule {
                    SkipInterestRule::Waived => waived_skip_intervals.borrow_mut().push((start, due)),
                    SkipInterestRule::AtEnd => at_end_skip_intervals.borrow_mut().push((start, due)),
                    _ => {}
                }
            }
        }
        if input.convention == DayCountConvention::Thirty360Us
            || matches!(freq, PaymentFrequency::Monthly | PaymentFrequency::SemiMonthly)
            || input.convention == DayCountConvention::ActualActualIcma
        {
            let code = |due_prev: Ymd, due: Option<Ymd>, anchor: u8| {
                if input.convention == DayCountConvention::ActualActualIcma {
                    encode_icma_anchor(anchor, is_364_freq(freq))
                } else if input.convention != DayCountConvention::Thirty360Us {
                    anchor
                } else if matches!(freq, PaymentFrequency::Monthly | PaymentFrequency::SemiMonthly) {
                    encode_us30_anchor(anchor, us30_period_clamps_31st(due_prev, due, anchor))
                } else {
                    encode_us30_anchor(0, anchor >= 30)
                }
            };
            let mut asch = anchor_schedule.borrow_mut();
            let mut prev_code = asch
                .iter()
                .rev()
                .find(|&&(ad, _)| ad <= agreed)
                .map(|&(_, c)| c);
            for k in (kept + 1)..dues.len() {
                let ck = code(dues[k - 1], Some(dues[k]), pa_list[k]);
                if prev_code != Some(ck) {
                    asch.retain(|&(d, _)| d < dues[k - 1]);
                    asch.push((dues[k - 1], ck));
                    prev_code = Some(ck);
                }
            }
            if let Some((&last_due, &last_anchor)) = dues.last().zip(pa_list.last()) {
                let post_c = code(last_due, None, *post_anc);
                if *post_anc != last_anchor || prev_code != Some(post_c) {
                    asch.retain(|&(d, _)| d < last_due);
                    asch.push((last_due, post_c));
                }
            }
        }
        let from = if input.billing_model == BillingModel::MonthlyOnBalance {
            from.max(interest_charged_to.get())
        } else {
            from
        };
        let ledger = (input.billing_model != BillingModel::Amortized).then_some((from, owed, 0));
        let mods_before = bal_mods_as_of_snapshot.iter().take_while(|&&(d, _)| d <= agreed).count();
        let known_len = b_list.len();
        run_tail_bills(
            agreed,
            kept,
            known_len,
            prin,
            ledger,
            None,
            mods_before,
            set_aside,
            pmt,
            None,
            &[],
            &rate_overrides_m,
            false,
            false,
            b_list,
            bd_list,
            dc_list,
            nb_list,
            ae_list,
            pa_list,
            io_flags,
        )?;
        Ok(())
    };
    // #192: Pre-mark waived/at-end skip intervals for post-agreement skips before a refund replays
    // ahead of the agreement's bill rebuild.
    let mark_later_skip_months = |refund_day: Ymd, b_list: &[ServicingBill], bd_list: &[(Ymd, Ymd)]| {
        for (i, &agreed) in agreement_days.iter().enumerate() {
            if agreed > refund_day || last_agreement.get().is_some_and(|(done, _)| agreed <= done) {
                continue;
            }
            let next_agreement = agreement_days.get(i + 1).copied();
            let changes: Vec<&ServicingChange> = later_changes
                .iter()
                .filter(|&&(d, _)| d > agreed && next_agreement.is_none_or(|n| d < n))
                .map(|&(_, c)| c)
                .collect();
            let last_named = changes.iter().filter_map(|c| match c {
                ServicingChange::Skip { due_date, .. } | ServicingChange::DueDate { due_date, .. } => Ymd::parse(due_date),
                _ => None,
            });
            let Some(last_named) = last_named.max() else { continue };
            let by_frequency = frequency_events.iter().rev().find(|e| e.eff == agreed);
            let by_modify = modify_events.iter().rev().find(|e| e.eff == agreed);
            let Some(first_due) = by_frequency.map(|e| e.first_due).or(by_modify.map(|e| e.first_due)) else { continue };
            let freq = frequency_events
                .iter()
                .rev()
                .find(|e| e.eff <= agreed)
                .map_or(active_freq_cell.get(), |e| e.payment_frequency);
            let mut anchor = by_frequency.and_then(|e| e.due_day).unwrap_or(first_due.day);
            let mut pair = by_frequency
                .and_then(|e| e.due_days)
                .unwrap_or_else(|| PaymentFrequency::default_semi_monthly_pair(first_due.day));
            let first_start = b_list
                .get(bd_list.iter().take_while(|&&(_, d)| d <= agreed).count())
                .filter(|_| by_frequency.is_some() && input.billing_model == BillingModel::MonthlyOnBalance)
                .and_then(|b| Ymd::parse(&b.period_start))
                .map_or(agreed, |d| d.min(agreed));
            let added_count: usize = changes
                .iter()
                .map(|c| match c {
                    ServicingChange::Term { add_payments, .. } => *add_payments as usize,
                    ServicingChange::Skip { extend_term: true, .. } => 1usize,
                    _ => 0usize,
                })
                .sum();
            let total_planned = by_modify.and_then(|e| e.payments.map(|n| n as usize + added_count));
            let mut dues = vec![first_due];
            while dues[dues.len() - 1] < last_named && dues.len() < freq.max_payments() as usize {
                dues.push(match freq {
                    PaymentFrequency::Monthly => first_due.add_months(dues.len() as i32, Some(anchor)),
                    _ => next_due_date_after(dues[dues.len() - 1], freq, anchor, pair),
                });
            }
            let mut skipped: Vec<(usize, SkipInterestRule)> = Vec::new();
            for change in changes {
                match change {
                    ServicingChange::DueDate { due_date, new_due_date, due_day, .. } => {
                        let pos = dues.iter().position(|&d| Some(d) == Ymd::parse(due_date));
                        if let Some((pos, new_due)) = pos.zip(Ymd::parse(new_due_date)) {
                            anchor = due_day.unwrap_or(new_due.day);
                            pair = PaymentFrequency::default_semi_monthly_pair(anchor);
                            move_due_dates(&mut dues, pos, new_due, freq, anchor, pair);
                        }
                    }
                    ServicingChange::Skip { due_date, interest, .. }
                        if matches!(interest, SkipInterestRule::Waived | SkipInterestRule::AtEnd) =>
                    {
                        let pos = dues.iter().position(|&d| Some(d) == Ymd::parse(due_date));
                        skipped.extend(pos.map(|pos| (pos, *interest)));
                    }
                    _ => {}
                }
            }
            for (pos, rule) in skipped {
                if total_planned.is_some_and(|tp| pos + 1 >= tp) {
                    continue;
                }
                let from = if pos == 0 { first_start } else { dues[pos - 1] };
                let to = next_agreement.map_or(dues[pos], |n| n.min(dues[pos]));
                let list = if rule == SkipInterestRule::Waived { &waived_skip_intervals } else { &at_end_skip_intervals };
                if from < to && !list.borrow().contains(&(from, to)) {
                    list.borrow_mut().push((from, to));
                }
            }
        }
    };
    #[allow(clippy::too_many_arguments)]
    let apply_modify_up_to = |cutoff: Ymd,
                              strict_before: bool,
                              m_idx: &mut usize,
                              prin: &mut i64,
                              unpaid_int: &mut i64,
                              at_end_int_opt: Option<&mut i64>,
                              open_def_opt: Option<&mut i64>,
                              sa_cents: &mut i64,
                              tot_forg: &mut i64,
                              tot_cap_prin: &mut i64,
                              tot_sa_from_prin: &mut i64,
                              tot_sa_from_int: &mut i64,
                              cur_reg_pmt: &mut i64,
                              b_list: &mut Vec<ServicingBill>,
                              bd_list: &mut Vec<(Ymd, Ymd)>,
                              dc_list: &mut Vec<i64>,
                              nb_list: &mut Vec<i64>,
                              ae_list: &mut Vec<i64>,
                              pa_list: &mut Vec<u8>,
                              io_flags: &mut Vec<bool>,
                              mod_recs: &mut Vec<ServicingModificationRecord>,
                              post_anc: &mut u8,
                              sm_pair: &mut [u8; 2]|
     -> Result<bool, String> {
        let mut applied_any = false;
        let mut at_end_ref = at_end_int_opt;
        let mut open_def_ref = open_def_opt;
        while *m_idx < modify_events.len()
            && (if strict_before {
                modify_events[*m_idx].eff < cutoff
            } else {
                modify_events[*m_idx].eff <= cutoff
            })
        {
            let cur_mi = *m_idx;
            let mv = modify_events[cur_mi].clone();
            *m_idx += 1;
            let already_settled_phase_a = modify_settled_cell.borrow()[cur_mi];
            modify_settled_cell.borrow_mut()[cur_mi] = true;
            applied_any = true;
            let clear = mv.past_due_bills == ModifyPastDueBillsRule::Clear;
            let is_open = |b: &ServicingBill, due: Ymd| due <= mv.eff && b.remaining_due_cents > 0;

            // Roll any waiting `AT_END`/`NEXT_BILL`/`NEXT_PAYMENTS` skip interest into `*unpaid_int`
            // before modifying so it is never lost across a modification (#112, #117).
            let keep_len = bd_list.iter().take_while(|&&(_, d)| d <= mv.eff).count();
            if !already_settled_phase_a {
                if input.billing_model == BillingModel::Amortized {
                    let (w_np, w_nb, w_ae) = if keep_len > 0 {
                        (
                            dc_list.get(keep_len - 1).copied().unwrap_or(0),
                            nb_list.get(keep_len - 1).copied().unwrap_or(0),
                            ae_list.get(keep_len - 1).copied().unwrap_or(0),
                        )
                    } else {
                        (
                            open_def_ref.as_deref().copied().unwrap_or(0),
                            opening_next_bill_int,
                            opening_at_end_int,
                        )
                    };
                    if keep_len == 0 {
                        if let Some(od) = open_def_ref.as_deref_mut() {
                            *od = 0;
                        }
                    }
                    let waiting_sum = checked_add_i64(
                        checked_add_i64(w_np, w_nb, "modifyWaitingInt")?,
                        w_ae,
                        "modifyWaitingInt",
                    )?;
                    if waiting_sum > 0 {
                        *unpaid_int = checked_add_i64(*unpaid_int, waiting_sum, "modifyWaitingInt")?;
                    }
                    // AMORTIZED keeps unpaid billed interest inside past-due bills: pull it out when clearing (#112).
                    if clear {
                        for (b, &(_, d)) in b_list.iter().zip(bd_list.iter()) {
                            if is_open(b, d) {
                                let billed = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                                *unpaid_int = checked_add_i64(*unpaid_int, billed, "modifyBilledInterest")?;
                            }
                        }
                    }
                } else if let Some(ae) = at_end_ref.as_deref_mut() {
                    if *ae > 0 {
                        *unpaid_int = checked_add_i64(*unpaid_int, *ae, "modifyWaitingAtEnd")?;
                        *ae = 0;
                    }
                }

                // 1. Handle unpaid interest rule (KEEP / ADD_TO_PRINCIPAL / FORGIVE)
                match mv.unpaid_interest {
                    ModifyUnpaidInterestRule::Keep => {}
                    ModifyUnpaidInterestRule::AddToPrincipal => {
                        let cap_i = (*unpaid_int).max(0);
                        if cap_i > 0 {
                            *prin = checked_add_i64(*prin, cap_i, "modifyCapitalizedPrincipal")?;
                            *tot_cap_prin = checked_add_i64(*tot_cap_prin, cap_i, "totalCapitalizedPrincipal")?;
                            *unpaid_int -= cap_i;
                            if input.billing_model == BillingModel::Amortized {
                                principal_moves.borrow_mut().push((mv.eff, cap_i));
                            }
                        }
                    }
                    ModifyUnpaidInterestRule::Forgive => {
                        let forg_i = (*unpaid_int).max(0);
                        if forg_i > 0 {
                            *tot_forg = checked_add_i64(*tot_forg, forg_i, "modifyForgivenInterest")?;
                            *unpaid_int -= forg_i;
                        }
                    }
                }

                // 2. Handle set-aside principal (#96 + #99)
                if mv.set_aside_cents > 0 {
                    let sa_p = mv.set_aside_cents.min(*prin);
                    *prin -= sa_p;
                    *sa_cents = checked_add_i64(*sa_cents, sa_p, "modifySetAside")?;
                    *tot_sa_from_prin = checked_add_i64(*tot_sa_from_prin, sa_p, "totalSetAsideFromPrin")?;
                    let rem_sa = mv.set_aside_cents - sa_p;
                    if rem_sa > 0 && *unpaid_int > 0 {
                        let sa_i = rem_sa.min(*unpaid_int);
                        *unpaid_int -= sa_i;
                        *sa_cents = checked_add_i64(*sa_cents, sa_i, "modifySetAside")?;
                        *tot_sa_from_int = checked_add_i64(*tot_sa_from_int, sa_i, "totalSetAsideFromInt")?;
                    }
                }
            }

            // 3. Handle past-due bills (CLEAR vs KEEP, #112)
            let (mut open_int, mut open_prin) = (0i64, 0i64);
            for (b, &(_, d)) in b_list.iter().zip(bd_list.iter()) {
                if !clear && is_open(b, d) {
                    open_int += (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                    open_prin += (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                }
            }
            let eff_unpaid_int = if already_settled_phase_a {
                modify_phase_a_unpaid_int.borrow()[cur_mi].unwrap_or(*unpaid_int)
            } else {
                *unpaid_int
            };
            if input.billing_model != BillingModel::Amortized {
                let open = open_int + open_prin;
                open_int = open.min(eff_unpaid_int.max(0));
                open_prin = open - open_int;
            } else {
                open_int = 0;
            }
            if clear {
                for (b, &(_, due_y)) in b_list.iter_mut().zip(bd_list.iter()) {
                    if due_y <= mv.eff && b.remaining_due_cents > 0 {
                        b.scheduled_interest_cents = b.paid_interest_cents;
                        b.scheduled_principal_cents = b.paid_principal_cents;
                        b.total_due_cents = b.total_paid_cents;
                        b.remaining_due_cents = 0;
                        b.days_past_due = 0;
                        b.status = "PAID".into();
                        io_closed.borrow_mut().insert(b.bill_no);
                    }
                }
            }

            // 4. Truncate all future bills strictly after `mv.eff` and replace starting at `mv.first_due`
            {
                let (dropped_count, dropped_cents) = b_list[keep_len..].iter().fold((0usize, 0i64), |(cnt, sum), b| {
                    if b.scheduled_fees_cents > 0 {
                        (cnt + 1, sum.saturating_add(b.scheduled_fees_cents))
                    } else {
                        (cnt, sum)
                    }
                });
                if dropped_count > 0 {
                    let mut aw = agreement_warnings_cell.borrow_mut();
                    if !aw.iter().any(|w| w.code == "PER_TERM_FEES_NOT_CARRIED_AFTER_AGREEMENT" && w.id.as_deref() == Some(mv.id.as_str())) {
                        aw.push(ServicingWarning {
                            code: "PER_TERM_FEES_NOT_CARRIED_AFTER_AGREEMENT".into(),
                            id: Some(mv.id.clone()),
                            date: Some(mv.eff.to_iso()),
                            message: format!(
                                "MODIFY {} on {} replaced {} future bill(s) carrying {}¢ of perTermFees; perTermFees are tied to original schedule periods and are not carried onto the new agreement schedule (add dated fees if fees continue).",
                                mv.id,
                                mv.eff.to_iso(),
                                dropped_count,
                                dropped_cents
                            ),
                        });
                    }
                }
            }
            b_list.truncate(keep_len);
            bd_list.truncate(keep_len);
            dc_list.truncate(keep_len);
            nb_list.truncate(keep_len);
            ae_list.truncate(keep_len);
            pa_list.truncate(keep_len);
            io_flags.truncate(keep_len);
            skipped_month_int.borrow_mut().truncate(keep_len);
            period_freqs_cell.borrow_mut().truncate(keep_len);
            period_sm_pairs_cell.borrow_mut().truncate(keep_len);
            overridden_bill_dates.borrow_mut().clear();
            io_end.set(io_end.get().min(keep_len));
            io_taken_off.borrow_mut().retain(|&no, _| no as usize <= keep_len);
            end_replaced_changes(mv.eff, keep_len);
            mob_forced_by_days.borrow_mut().retain(|&no| no as usize <= keep_len);
            if keep_len > 0 {
                dc_list[keep_len - 1] = 0;
                nb_list[keep_len - 1] = 0;
                ae_list[keep_len - 1] = 0;
            }

            let mod_freq = active_freq_cell.get();
            let mod_ppy = mod_freq.periods_per_year_u32();
            let mod_use_anchor = matches!(
                mod_freq,
                PaymentFrequency::Monthly | PaymentFrequency::SemiMonthly
            ) || input.convention == DayCountConvention::ActualActualIcma;
            let mut mod_anchor = mv.first_due.day;
            if mod_freq == PaymentFrequency::SemiMonthly {
                let matches_existing = sm_pair.iter().any(|&d| {
                    d.min(days_in_month(mv.first_due.year, mv.first_due.month)) == mv.first_due.day
                });
                if matches_existing {
                    mod_anchor = (*sm_pair)[1];
                } else {
                    *sm_pair = PaymentFrequency::default_semi_monthly_pair(mod_anchor);
                }
            }
            let mod_anchor = mod_freq.month_end_due_day(input.convention, mod_anchor, *sm_pair);
            *post_anc = mod_anchor;
            let before = code_before(mv.eff);
            let mod_anchor_opt_for_period = |is_first: bool| -> Option<u8> {
                if input.convention == DayCountConvention::ActualActualIcma {
                    Some(encode_icma_anchor(mod_anchor, is_364_freq(mod_freq)))
                } else if input.convention == DayCountConvention::Thirty360Us {
                    if !mod_use_anchor {
                        Some(encode_us30_anchor(0, mod_anchor >= 30))
                    } else if is_first {
                        Some(encode_us30_anchor(
                            mod_anchor,
                            us30_rest_clamps_31st(before, mv.eff, mv.first_due, mod_anchor),
                        ))
                    } else {
                        Some(encode_us30_anchor(mod_anchor, mod_anchor >= 30))
                    }
                } else if mod_use_anchor {
                    Some(mod_anchor)
                } else {
                    None
                }
            };
            if input.convention == DayCountConvention::Thirty360Us || mod_use_anchor {
                let mut asch = anchor_schedule.borrow_mut();
                asch.retain(|&(d, _)| d < mv.eff);
                if let Some(c0) = mod_anchor_opt_for_period(true) {
                    asch.push((mv.eff, c0));
                    if let Some(c1) = mod_anchor_opt_for_period(false) {
                        if c1 != c0 {
                            asch.push((mv.first_due, c1));
                        }
                    }
                }
            }
            let mod_rate_m = mv
                .annual_rate_m
                .unwrap_or_else(|| rate_timeline.contract_rate_at(mv.eff).0);

            // What stays due in bills left open is excluded from the new modified terms (#112).
            let mod_prin = (*prin - open_prin).max(0);
            let mod_open_int = (eff_unpaid_int - open_int).max(0);
            let mod_sa = *sa_cents;
            // In AMORTIZED, `mod_open_int` is now embedded into the new bills' `scheduled_interest_cents`,
            // so move it out of `amort_opening_int_remaining` onto `dc_list[keep_len - 1]` (prevents double-count!).
            if input.billing_model == BillingModel::Amortized && mod_open_int > 0 {
                *unpaid_int = (*unpaid_int - mod_open_int).max(0);
                if let Some(last_dc) = dc_list.last_mut() {
                    *last_dc = checked_add_i64(*last_dc, mod_open_int, "modifyKeptDeferredInt")?;
                } else if let Some(od) = open_def_ref.as_deref_mut() {
                    *od = checked_add_i64(*od, mod_open_int, "modifyKeptDeferredInt")?;
                }
            }

            // Helper to simulate a candidate payment over a list of due dates starting from `mv.eff`
            let mob_first_mod_by_days = input.billing_model == BillingModel::MonthlyOnBalance
                && !mod_freq.is_whole_period(mv.eff, mv.first_due, mod_anchor, *sm_pair);
            let sim_modify = |due_list: &[Ymd], pmt_c: i64| -> Result<(i64, i64), String> {
                let mut sb = mod_prin;
                let mut si_rem = mod_open_int;
                let mut s_sa = mod_sa;
                let mut prev = mv.eff;
                let mut tot_int = mod_open_int;
                let mut last_pmt = 0i64;
                for (i, &due_d) in due_list.iter().enumerate() {
                    let p_int = if sb <= 0
                        || (input.billing_model == BillingModel::MonthlyOnBalance
                            && due_d <= interest_charged_to.get())
                    {
                        0
                    } else if input.billing_model == BillingModel::MonthlyOnBalance
                        && !(i == 0 && mob_first_mod_by_days)
                    {
                        let num = (sb as i128) * (mod_rate_m as i128);
                        let den = (mod_ppy as i128) * 1_000_000i128;
                        i128_to_i64_checked(round_rational(num, den, input.rounding_mode), "modMobInt")?
                    } else {
                        try_interest_cents_exact(
                            sb,
                            mod_rate_m,
                            prev,
                            due_d,
                            input.convention,
                            input.rounding_mode,
                            mod_anchor_opt_for_period(i == 0),
                            mod_ppy,
                        )?
                    };
                    tot_int = checked_add_i64(tot_int, p_int, "modTotInt")?;
                    si_rem = checked_add_i64(si_rem, p_int, "modIntRem")?;
                    let need = checked_add_i64(checked_add_i64(sb, s_sa, "modNeed")?, si_rem, "modNeed")?;
                    if i + 1 == due_list.len() || pmt_c >= need {
                        last_pmt = need;
                        break;
                    }
                    let pi = pmt_c.min(si_rem);
                    si_rem -= pi;
                    let rem1 = pmt_c - pi;
                    let pp = rem1.min(sb);
                    sb -= pp;
                    let rem2 = rem1 - pp;
                    let psa = rem2.min(s_sa);
                    s_sa -= psa;
                    last_pmt = pmt_c;
                    prev = due_d;
                }
                Ok((last_pmt, tot_int))
            };

            let build_n_dates = |n: u32| -> Vec<Ymd> {
                let mut out = Vec::with_capacity(n as usize);
                if n == 0 {
                    return out;
                }
                out.push(mv.first_due);
                for k in 1..n {
                    let prev_d = *out.last().unwrap();
                    let next_d = if mod_freq == PaymentFrequency::Monthly {
                        mv.first_due.add_months(k as i32, Some(mod_anchor))
                    } else {
                        next_due_date_after(prev_d, mod_freq, mod_anchor, *sm_pair)
                    };
                    out.push(next_d);
                }
                out
            };

            let (new_due_dates, solved_pmt) = match (mv.payments, mv.payment_cents) {
                (Some(n), Some(p)) => {
                    if keep_len + (n as usize) > max_payments as usize {
                        return Err(format!(
                            "MODIFY '{}' total payments {} exceed {} limit",
                            mv.id,
                            keep_len + n as usize,
                            max_payments
                        ));
                    }
                    (build_n_dates(n), p)
                }
                (Some(n), None) => {
                    if keep_len + (n as usize) > max_payments as usize {
                        return Err(format!(
                            "MODIFY '{}' total payments {} exceed {} limit",
                            mv.id,
                            keep_len + n as usize,
                            max_payments
                        ));
                    }
                    let dts = build_n_dates(n);
                    // Binary search for the exact payment that makes the last bill (excluding `mod_sa`)
                    // equal to the regular payments (#112).
                    let best_p = if mod_prin == 0 && mod_open_int == 0 {
                        0
                    } else {
                        let gap = |p: i64| -> Result<i64, String> {
                            Ok(sim_modify(&dts, p)?.0 - mod_sa - p)
                        };
                        let mut lo = 0i64;
                        let mut hi = (mod_prin + mod_open_int).max(1).saturating_mul(2).min(MAX_MONETARY_CENTS);
                        while hi < MAX_MONETARY_CENTS && gap(hi)? > 0 {
                            hi = hi.saturating_mul(2).min(MAX_MONETARY_CENTS);
                        }
                        while hi - lo > 1 {
                            let mid = lo + (hi - lo) / 2;
                            if gap(mid)? > 0 {
                                lo = mid;
                            } else {
                                hi = mid;
                            }
                        }
                        if gap(lo)?.abs() < gap(hi)?.abs() { lo } else { hi }.max(1)
                    };
                    (dts, best_p)
                }
                (None, Some(p)) => {
                    // Solve number of payments needed at fixed payment `p`
                    let max_rem = (max_payments as usize).saturating_sub(keep_len);
                    let mut dts: Vec<Ymd> = Vec::new();
                    let mut sb = mod_prin;
                    let mut si_rem = mod_open_int;
                    let mut s_sa = mod_sa;
                    let mut prev = mv.eff;
                    let mut k = 0u32;
                    while sb > 0 || si_rem > 0 || s_sa > 0 {
                        if dts.len() >= max_rem {
                            return Err(format!(
                                "MODIFY '{}' paymentCents {} does not amortize balance within {} payment limit",
                                mv.id, p, max_payments
                            ));
                        }
                        let due_d = if k == 0 {
                            mv.first_due
                        } else if mod_freq == PaymentFrequency::Monthly {
                            mv.first_due.add_months(k as i32, Some(mod_anchor))
                        } else {
                            next_due_date_after(*dts.last().unwrap(), mod_freq, mod_anchor, *sm_pair)
                        };
                        let p_int = if sb <= 0
                            || (input.billing_model == BillingModel::MonthlyOnBalance
                                && due_d <= interest_charged_to.get())
                        {
                            0
                        } else if input.billing_model == BillingModel::MonthlyOnBalance
                            && !(k == 0 && mob_first_mod_by_days)
                        {
                            let num = (sb as i128) * (mod_rate_m as i128);
                            let den = (mod_ppy as i128) * 1_000_000i128;
                            i128_to_i64_checked(round_rational(num, den, input.rounding_mode), "modMobInt")?
                        } else {
                            try_interest_cents_exact(
                                sb,
                                mod_rate_m,
                                prev,
                                due_d,
                                input.convention,
                                input.rounding_mode,
                                mod_anchor_opt_for_period(k == 0),
                                mod_ppy,
                            )?
                        };
                        si_rem = checked_add_i64(si_rem, p_int, "modIntRem")?;
                        let need = checked_add_i64(checked_add_i64(sb, s_sa, "modNeed")?, si_rem, "modNeed")?;
                        dts.push(due_d);
                        if p >= need {
                            break;
                        }
                        if k >= 2 && p <= p_int && si_rem > mod_open_int {
                            return Err(format!(
                                "MODIFY '{}' paymentCents {} is less than periodic interest ({}¢) and will never amortize",
                                mv.id, p, p_int
                            ));
                        }
                        let pi = p.min(si_rem);
                        si_rem -= pi;
                        let rem1 = p - pi;
                        let pp = rem1.min(sb);
                        sb -= pp;
                        let rem2 = rem1 - pp;
                        let psa = rem2.min(s_sa);
                        s_sa -= psa;
                        prev = due_d;
                        k += 1;
                    }
                    if dts.is_empty() {
                        dts.push(mv.first_due);
                    }
                    (dts, p)
                }
                (None, None) => unreachable!("validated upfront"),
            };

            // Build the new bills starting from `mv.eff` -> `new_due_dates`
            let mut sb = mod_prin;
            let mut rem_sa = mod_sa;
            let mut si_rem = mod_open_int;
            let mut prev = mv.eff;
            let mut tot_rem_int = mod_open_int;
            let mut last_bill_pmt = 0i64;
            let n_new = new_due_dates.len();
            for (j, &due_d) in new_due_dates.iter().enumerate() {
                let p_int = if sb <= 0
                    || (input.billing_model == BillingModel::MonthlyOnBalance
                        && due_d <= interest_charged_to.get())
                {
                    0
                } else {
                    // The payment was solved at the agreed rate. What a bill asks follows the rates really in force on its days:
                    // a stop of interest that still runs, or a rate change agreed later. `MONTHLY_ON_BALANCE` keeps the rate of
                    // the month's first day for the whole month; only a stop of interest cuts the month.
                    let is_mob = input.billing_model == BillingModel::MonthlyOnBalance;
                    let (cut, base_m, rates) = if is_mob {
                        mob_period_rate_plan(
                            &rate_timeline,
                            &rate_overrides_m,
                            effective_base_rate_m,
                            prev,
                            due_d,
                            input.partial_months.period_length_is_by_days(),
                            None,
                        )
                    } else {
                        (true, effective_base_rate_m, rate_overrides_m.clone())
                    };
                    if is_mob && !cut && !(j == 0 && mob_first_mod_by_days) {
                        let num = (sb as i128) * (base_m as i128);
                        let den = (mod_ppy as i128) * 1_000_000i128;
                        i128_to_i64_checked(round_rational(num, den, input.rounding_mode), "modMobInt")?
                    } else if is_mob {
                        let wps = mob_whole_period_share_at(
                            prev,
                            due_d,
                            prev,
                            due_d,
                            mod_freq,
                            mod_anchor,
                            *sm_pair,
                            j == 0 && mob_first_mod_by_days,
                            rate_timeline.has_suspension_in(prev, due_d),
                        );
                        mob_accrue_across_rates_and_anchors(
                            sb,
                            prev,
                            due_d,
                            base_m,
                            &rates,
                            input.convention,
                            input.rounding_mode,
                            mod_anchor_opt_for_period(j == 0),
                            &[],
                            mod_ppy,
                            wps,
                            None,
                            None,
                        )?
                        .0
                    } else {
                        accrue_across_rates_exact(
                            sb,
                            prev,
                            due_d,
                            base_m,
                            &rates,
                            input.convention,
                            input.rounding_mode,
                            mod_anchor_opt_for_period(j == 0),
                            mod_ppy,
                            None,
                            None,
                        )?
                        .0
                    }
                };
                if j == 0 && mob_first_mod_by_days {
                    mob_forced_by_days.borrow_mut().insert((keep_len + 1) as u32);
                } else if j == 0 {
                    mob_forced_by_days.borrow_mut().remove(&((keep_len + 1) as u32));
                }
                tot_rem_int = checked_add_i64(tot_rem_int, p_int, "modTotRemInt")?;
                let tot_i = checked_add_i64(si_rem, p_int, "modSchedInt")?;
                let (si, sp, sb_used) = if j + 1 == n_new {
                    si_rem = 0;
                    let sa_now = rem_sa;
                    rem_sa = 0;
                    (tot_i, checked_add_i64(sb, sa_now, "modFinalPrin")?, sb)
                } else {
                    let ib = tot_i.min(solved_pmt);
                    si_rem = tot_i - ib;
                    let pb = (solved_pmt - ib).min(sb);
                    let sa_now = if sb == pb {
                        (solved_pmt - ib - pb).min(rem_sa)
                    } else {
                        0
                    };
                    rem_sa -= sa_now;
                    (ib, checked_add_i64(pb, sa_now, "modPrinPlusSa")?, pb)
                };
                let closing = (sb - sb_used).max(0);
                let td = checked_add_i64(si, sp, "modBillTotal")?;
                if j + 1 == n_new {
                    last_bill_pmt = td;
                }
                let open_d = if input.pre_bill_days > 0 {
                    let sh = due_d.add_days(-(input.pre_bill_days as i64));
                    if sh < prev { prev } else { sh }
                } else {
                    due_d
                };
                let new_no = (b_list.len() + 1) as u32;
                let bill_rate_m = rate_timeline.effective_rate_at(prev);
                bd_list.push((open_d, due_d));
                dc_list.push(si_rem);
                nb_list.push(0);
                ae_list.push(0);
                pa_list.push(mod_anchor);
                io_flags.push(false);
                skipped_month_int.borrow_mut().push(0);
                period_freqs_cell.borrow_mut().push(mod_freq);
                period_sm_pairs_cell.borrow_mut().push(*sm_pair);
                bill_period_accrued_by_due.borrow_mut().insert(due_d, p_int);
                b_list.push(ServicingBill {
                    bill_no: new_no,
                    period_start: prev.to_iso(),
                    open_date: open_d.to_iso(),
                    due_date: due_d.to_iso(),
                    annual_rate_bps: (bill_rate_m + 50) / 100,
                    annual_rate_pct: (bill_rate_m as f64) / 10_000.0,
                    opening_balance_cents: sb,
                    balance_mod_cents: 0,
                    scheduled_interest_cents: si,
                    scheduled_fees_cents: 0,
                    scheduled_principal_cents: sp,
                    total_due_cents: td,
                    paid_interest_cents: 0,
                    paid_fees_cents: 0,
                    paid_principal_cents: 0,
                    total_paid_cents: 0,
                    remaining_due_cents: td,
                    closing_balance_cents: closing,
                    status: "UPCOMING".into(),
                    days_past_due: 0,
                    split_payment: false,
                    payments: Vec::new(),
                    change_ids: vec![mv.id.clone()],
                    late_fee_credit_cents: 0,
                });
                sb = closing;
                prev = due_d;
            }
            *cur_reg_pmt = solved_pmt;
            mod_recs.push(ServicingModificationRecord {
                id: mv.id.clone(),
                effective_date: mv.eff.to_iso(),
                first_due_date: mv.first_due.to_iso(),
                new_principal_cents: mod_prin,
                set_aside_cents: mod_sa,
                annual_rate_pct: (mod_rate_m as f64) / 10_000.0,
                payment_cents: solved_pmt,
                payments: n_new as u32,
                last_due_date: new_due_dates.last().map(|d| d.to_iso()).unwrap_or_default(),
                last_payment_cents: last_bill_pmt,
                total_remaining_interest_cents: tot_rem_int,
            });
            let last_of_day = modify_events.get(*m_idx).is_none_or(|e| e.eff > mv.eff)
                && !frequency_events.iter().any(|e| e.eff == mv.eff);
            if last_of_day {
                if let Some(od) = open_def_ref.as_deref() {
                    opening_deferred_int_cell.set(*od);
                }
                let amortized = input.billing_model == BillingModel::Amortized;
                apply_later_changes(
                    mv.eff,
                    keep_len,
                    if amortized { mod_prin } else { *prin },
                    eff_unpaid_int,
                    mv.eff,
                    mod_sa,
                    solved_pmt,
                    b_list,
                    bd_list,
                    dc_list,
                    nb_list,
                    ae_list,
                    pa_list,
                    io_flags,
                    post_anc,
                    sm_pair,
                )?;
            }
            last_due_cell.set(bd_list.last().map(|&(_, d)| d));
        }
        Ok(applied_any)
    };

    // `replaced` is the first open bill of the old schedule: its balance is what this month's days were counted on (#202).
    let cut_month = |new_balance: i64, from: Ymd, agreed: Ymd, replaced: Option<&ServicingBill>, was_io: bool| -> Result<CutMonth, String> {
        let mut moved: Vec<DatedCents> = principal_moves.borrow().clone();
        moved.extend(bal_mods_as_of_snapshot.iter().copied());
        moved.extend(amort_refund_moves.borrow().iter().copied());
        if was_io {
            // Interest-only bills follow the real balance day by day.
            moved.extend(amort_paid_ahead.borrow().iter().copied());
        }
        moved.retain(|&(d, _)| d > from && d <= agreed);
        moved.sort_by_key(|m| m.0);
        let mut refunded = 0i64;
        for &(d, a) in amort_refund_moves.borrow().iter() {
            if d > from && d <= agreed {
                refunded = checked_add_i64(refunded, a, "cutMonthRefunded")?;
            }
        }
        let counted = match replaced.filter(|_| !was_io) {
            Some(b) => checked_add_i64(
                checked_add_i64(b.opening_balance_cents, b.balance_mod_cents, "cutMonthCounted")?,
                refunded,
                "cutMonthCounted",
            )?,
            None => new_balance,
        };
        if counted != new_balance {
            moved.push((agreed, checked_sub_i64(new_balance, counted, "cutMonthDelta")?));
        }
        let brought = opening_parsed.as_ref().and_then(|po| {
            let split = Ymd::parse(po.op.current_period_split_date.as_deref()?)?;
            Some((split, po.op.current_period_pre_split_interest_cents?, po.op.current_period_stub_principal_cents))
        });
        if let Some((split, so_far, stub)) = brought.filter(|b| b.0 >= from && b.0 <= agreed) {
            moved.retain(|m| m.0 >= split);
            let mut rem_moved = 0i64;
            for &(_, a) in &moved {
                rem_moved = checked_add_i64(rem_moved, a, "cutMonthRemMoved")?;
            }
            let bal = match stub {
                Some(s) => s,
                None => checked_sub_i64(new_balance, rem_moved, "cutMonthBalance")?,
            };
            return Ok(CutMonth { from: split, so_far, balance: bal, moved });
        }
        let mut all_moved = 0i64;
        for &(_, a) in &moved {
            all_moved = checked_add_i64(all_moved, a, "cutMonthAllMoved")?;
        }
        Ok(CutMonth {
            from,
            so_far: 0,
            balance: checked_sub_i64(new_balance, all_moved, "cutMonthBalance")?,
            moved,
        })
    };
    // #145 Missing #5: Chronological payment-frequency change (`MONTHLY` -> `BI_WEEKLY`, `WEEKLY`, `SEMI_MONTHLY`, etc.).
    let mut frequency_idx = 0usize;
    #[allow(clippy::too_many_arguments)]
    let apply_frequency_up_to = |cutoff: Ymd,
                                 strict_before: bool,
                                 f_idx: &mut usize,
                                 prin: i64,
                                 unpaid_int: &mut i64,
                                 open_def_opt: Option<&mut i64>,
                                 sa_cents: i64,
                                 accrued_through_opt: Option<Ymd>,
                                 cur_reg_pmt: &mut i64,
                                 b_list: &mut Vec<ServicingBill>,
                                 bd_list: &mut Vec<(Ymd, Ymd)>,
                                 dc_list: &mut Vec<i64>,
                                 nb_list: &mut Vec<i64>,
                                 ae_list: &mut Vec<i64>,
                                 pa_list: &mut Vec<u8>,
                                 io_flags: &mut Vec<bool>,
                                 post_anc: &mut u8,
                                 sm_pair: &mut [u8; 2]|
     -> Result<bool, String> {
        let mut applied_any = false;
        let mut open_def_ref = open_def_opt;
        while *f_idx < frequency_events.len()
            && (if strict_before {
                frequency_events[*f_idx].eff < cutoff
            } else {
                frequency_events[*f_idx].eff <= cutoff
            })
        {
            let fe = frequency_events[*f_idx].clone();
            *f_idx += 1;
            applied_any = true;
            let old_last_due = bd_list.last().map(|&(_, d)| d).unwrap_or(fe.first_due);
            let keep_len = bd_list.iter().take_while(|&&(_, d)| d <= fe.eff).count();
            let mut open_prin: i64 = b_list
                .iter()
                .zip(bd_list.iter())
                .take(keep_len)
                .filter(|(b, &(_, d))| d <= fe.eff && b.remaining_due_cents > 0)
                .map(|(b, _)| (b.scheduled_principal_cents - b.paid_principal_cents).max(0))
                .fold(0i64, i64::saturating_add);
            // #186 Case 5: `AMORTIZED` keeps a late bill's interest inside that bill, as in `MODIFY` (#112).
            let amortized = input.billing_model == BillingModel::Amortized;
            let mut open_int: i64 = b_list
                .iter()
                .zip(bd_list.iter())
                .take(keep_len)
                .filter(|(b, &(_, d))| !amortized && d <= fe.eff && b.remaining_due_cents > 0)
                .map(|(b, _)| (b.scheduled_interest_cents - b.paid_interest_cents).max(0))
                .fold(0i64, i64::saturating_add);
            if !amortized {
                // A payment for a late bill pays all interest since then first, as in `MODIFY`.
                let open = checked_add_i64(open_int, open_prin, "freqOpenDue")?;
                open_int = open.min((*unpaid_int).max(0));
                open_prin = open - open_int;
            }
            let replaced = b_list.get(keep_len).cloned();
            let was_io = io_flags.get(keep_len).copied().unwrap_or(false);
            // The open bill of an earlier `MODIFY` starts on that agreement day; the days before it are already charged.
            let open_bill_start = b_list.get(keep_len).and_then(|b| Ymd::parse(&b.period_start));
            let (carry_np, carry_nb, carry_ae) = if keep_len > 0 {
                (
                    dc_list.get(keep_len - 1).copied().unwrap_or(0),
                    nb_list.get(keep_len - 1).copied().unwrap_or(0),
                    ae_list.get(keep_len - 1).copied().unwrap_or(0),
                )
            } else if amortized {
                (
                    open_def_ref.as_deref_mut().map_or(0, std::mem::take),
                    opening_next_bill_int,
                    opening_at_end_int,
                )
            } else {
                (0, 0, 0)
            };
            // In the other two models the interest of a skipped bill already waits in `unpaid_int` (#202).
            let (carry_np, carry_nb) = if amortized { (carry_np, carry_nb) } else { (0, 0) };

            {
                let (dropped_count, dropped_cents) = b_list[keep_len..].iter().fold((0usize, 0i64), |(cnt, sum), b| {
                    if b.scheduled_fees_cents > 0 {
                        (cnt + 1, sum.saturating_add(b.scheduled_fees_cents))
                    } else {
                        (cnt, sum)
                    }
                });
                if dropped_count > 0 {
                    let mut aw = agreement_warnings_cell.borrow_mut();
                    if !aw.iter().any(|w| w.code == "PER_TERM_FEES_NOT_CARRIED_AFTER_AGREEMENT" && w.id.as_deref() == Some(fe.id.as_str())) {
                        aw.push(ServicingWarning {
                            code: "PER_TERM_FEES_NOT_CARRIED_AFTER_AGREEMENT".into(),
                            id: Some(fe.id.clone()),
                            date: Some(fe.eff.to_iso()),
                            message: format!(
                                "FREQUENCY {} on {} replaced {} future bill(s) carrying {}¢ of perTermFees; perTermFees are tied to original schedule periods and are not carried onto the new agreement schedule (add dated fees if fees continue).",
                                fe.id,
                                fe.eff.to_iso(),
                                dropped_count,
                                dropped_cents
                            ),
                        });
                    }
                }
            }
            b_list.truncate(keep_len);
            bd_list.truncate(keep_len);
            dc_list.truncate(keep_len);
            nb_list.truncate(keep_len);
            ae_list.truncate(keep_len);
            pa_list.truncate(keep_len);
            io_flags.truncate(keep_len);
            skipped_month_int.borrow_mut().truncate(keep_len);
            period_freqs_cell.borrow_mut().truncate(keep_len);
            period_sm_pairs_cell.borrow_mut().truncate(keep_len);
            overridden_bill_dates.borrow_mut().clear();
            io_end.set(io_end.get().min(keep_len));
            io_taken_off.borrow_mut().retain(|&no, _| no as usize <= keep_len);
            let prev_agreement_date = last_agreement.get().map(|(d, _)| d);
            end_replaced_changes(fe.eff, keep_len);
            mob_forced_by_days.borrow_mut().retain(|&no| no as usize <= keep_len);
            if keep_len > 0 {
                dc_list[keep_len - 1] = 0;
                nb_list[keep_len - 1] = 0;
                ae_list[keep_len - 1] = 0;
            }
            let first_period_start = bd_list
                .last()
                .map(|&(_, d)| d)
                .or_else(|| opening_charged_through_cell.get())
                .or_else(|| opening_parsed.as_ref().and_then(|po| po.current_period_start))
                .unwrap_or(schedule_start);
            let first_period_start = open_bill_start
                .filter(|&d| d > first_period_start && d <= fe.eff)
                .unwrap_or(first_period_start);
            // #192: Days before `fe.eff` inside a superseded `WAIVED` skip month stay free across all 3 models.
            let first_period_start = if waived_skip_intervals
                .borrow()
                .iter()
                .any(|&(a, b)| a <= first_period_start && b >= fe.eff)
            {
                fe.eff
            } else {
                first_period_start
            };

            let old_freq = active_freq_cell.get();
            let old_anchor = *post_anc;
            let old_sm_pair = *sm_pair;
            let new_freq = fe.payment_frequency;
            let new_ppy = new_freq.periods_per_year_u32();
            let new_sm_pair = fe
                .due_days
                .unwrap_or_else(|| PaymentFrequency::default_semi_monthly_pair(fe.first_due.day));
            let new_anchor = fe.due_day.unwrap_or(if new_freq == PaymentFrequency::SemiMonthly {
                new_sm_pair[1]
            } else {
                fe.first_due.day
            });
            active_freq_cell.set(new_freq);
            if new_freq == PaymentFrequency::SemiMonthly {
                *sm_pair = new_sm_pair;
            }
            let new_anchor = new_freq.month_end_due_day(input.convention, new_anchor, new_sm_pair);
            *post_anc = new_anchor;
            let new_use_anchor = matches!(
                new_freq,
                PaymentFrequency::Monthly | PaymentFrequency::SemiMonthly
            ) || input.convention == DayCountConvention::ActualActualIcma;
            let freq_rate_m = rate_timeline.contract_rate_at(fe.eff).0;
            let freq_prin = (prin - open_prin).max(0);
            let freq_int = checked_add_i64(
                checked_add_i64(
                    (*unpaid_int - open_int).max(0),
                    carry_np,
                    "freqInt",
                )?,
                checked_add_i64(carry_nb, carry_ae, "freqInt")?,
                "freqInt",
            )?
            .max(0);
            // #186 Case 2: In `AMORTIZED` the new bills now ask for this waiting interest, so until
            // the first one is due it sits on the last kept bill (or `open_def_ref`), preventing
            // double counting or disappearing until the first due date.
            if amortized && freq_int > 0 {
                *unpaid_int = 0;
                if let Some(last_dc) = dc_list.last_mut() {
                    *last_dc = freq_int;
                } else if let Some(od) = open_def_ref.as_deref_mut() {
                    *od = freq_int;
                }
            }
            let cut = if amortized {
                Some(cut_month(freq_prin, first_period_start, fe.eff, replaced.as_ref(), was_io)?)
            } else {
                None
            };
            if let Some(cut) = &cut {
                // The payoffs until the first due date count the month the same way (#202).
                let mut moves = principal_moves.borrow_mut();
                let known: Vec<DatedCents> = moves
                    .iter()
                    .copied()
                    .chain(bal_mods_as_of_snapshot.iter().copied())
                    .filter(|&(d, _)| d > first_period_start && d <= fe.eff)
                    .collect();
                let mut fresh = cut.moved.clone();
                for m in known {
                    if let Some(at) = fresh.iter().position(|f| *f == m) {
                        fresh.remove(at);
                    }
                }
                moves.append(&mut fresh);
                amort_refund_moves.borrow_mut().retain(|&(d, _)| d <= first_period_start || d > fe.eff);
                amort_paid_ahead.borrow_mut().clear();
            }
            let max_rem = new_freq.max_payments().saturating_sub(keep_len as u32).max(1);

            let build_n_dates = |n: u32| -> Vec<Ymd> {
                let mut out = Vec::with_capacity(n as usize);
                if n == 0 {
                    return out;
                }
                out.push(fe.first_due);
                for k in 1..n {
                    let prev_d = *out.last().unwrap();
                    let next_d = if new_freq == PaymentFrequency::Monthly {
                        fe.first_due.add_months(k as i32, Some(new_anchor))
                    } else {
                        next_due_date_after(prev_d, new_freq, new_anchor, new_sm_pair)
                    };
                    out.push(next_d);
                }
                out
            };

            let period_start_for_freq_check = bd_list
                .last()
                .map(|&(_, d)| d)
                .or_else(|| opening_parsed.as_ref().and_then(|po| po.current_period_start))
                .or_else(|| opening_charged_through_cell.get())
                .unwrap_or(schedule_start);
            let period_start_for_freq_check = prev_agreement_date
                .filter(|&d| d > period_start_for_freq_check && d < fe.eff)
                .unwrap_or(period_start_for_freq_check);
            let period_start_for_freq_check = if waived_skip_intervals
                .borrow()
                .iter()
                .any(|&(a, b)| a <= period_start_for_freq_check && b >= fe.eff)
            {
                fe.eff
            } else {
                period_start_for_freq_check
            };
            let first_keeps_old_freq = (old_freq != PaymentFrequency::SemiMonthly || old_sm_pair == new_sm_pair)
                && old_freq.is_whole_period(period_start_for_freq_check, fe.first_due, old_anchor, old_sm_pair);
            let first_is_whole_old_period = input.billing_model == BillingModel::MonthlyOnBalance && first_keeps_old_freq;
            let first_mob_ppy = if first_is_whole_old_period {
                old_freq.periods_per_year_u32()
            } else {
                new_ppy
            };
            let mob_first_freq_by_days = input.billing_model == BillingModel::MonthlyOnBalance
                && !first_is_whole_old_period
                && !new_freq.is_whole_period(first_period_start, fe.first_due, new_anchor, new_sm_pair);
            let freq_first_prev = first_period_start;
            let dsi_accrued_through = accrued_through_opt.unwrap_or(fe.eff.max(first_period_start));
            let before = code_before(fe.eff);
            let new_anchor_opt_for_period = |is_first: bool| -> Option<u8> {
                if input.convention == DayCountConvention::ActualActualIcma {
                    let (a_day, a_freq) = if is_first && first_keeps_old_freq {
                        (old_anchor, old_freq)
                    } else {
                        (new_anchor, new_freq)
                    };
                    Some(encode_icma_anchor(a_day, is_364_freq(a_freq)))
                } else if input.convention == DayCountConvention::Thirty360Us {
                    if !new_use_anchor {
                        Some(encode_us30_anchor(0, new_anchor >= 30))
                    } else if is_first {
                        Some(encode_us30_anchor(
                            new_anchor,
                            us30_rest_clamps_31st(before, fe.eff, fe.first_due, new_anchor),
                        ))
                    } else {
                        Some(encode_us30_anchor(new_anchor, new_anchor >= 30))
                    }
                } else if new_use_anchor {
                    Some(new_anchor)
                } else {
                    None
                }
            };
            if input.convention == DayCountConvention::Thirty360Us
                || input.convention == DayCountConvention::Thirty360
                || new_use_anchor
            {
                let mut asch = anchor_schedule.borrow_mut();
                if first_keeps_old_freq {
                    // #204 #5 / #205 / H3-freq-bw-0228: keep the open whole transition period on
                    // the old anchor/frequency until `fe.first_due` so one-piece and handed-over match identically.
                    asch.retain(|&(d, _)| d < fe.first_due);
                    let prev_c = asch.last().map(|&(_, c)| c);
                    if let Some(c1) = new_anchor_opt_for_period(false) {
                        if prev_c != Some(c1) {
                            asch.push((fe.first_due, c1));
                        }
                    } else if input.convention == DayCountConvention::Thirty360 {
                        asch.push((fe.first_due, 0));
                    }
                } else {
                    asch.retain(|&(d, _)| d < fe.eff);
                    if let Some(c0) = new_anchor_opt_for_period(true) {
                        asch.push((fe.eff, c0));
                        if let Some(c1) = new_anchor_opt_for_period(false) {
                            if c1 != c0 {
                                asch.push((fe.first_due, c1));
                            }
                        }
                    } else if input.convention == DayCountConvention::Thirty360 {
                        asch.push((fe.eff, 0));
                    }
                }
            }
            // #186 Case 4 + causality: Only rate changes effective on or before `fe.eff` may affect
            // the rebuilt schedule; future rate changes are applied chronologically later.
            let earlier_rates: Vec<(Ymd, i64)> = rate_overrides_m
                .iter()
                .copied()
                .filter(|&(d, _)| d <= fe.eff)
                .collect();
            let freq_interest_at = |rates: &[(Ymd, i64)], bal: i64, from_d: Ymd, to_d: Ymd, is_first: bool| -> Result<i64, String> {
                let eff_ppy = if is_first && first_keeps_old_freq {
                    old_freq.periods_per_year_u32()
                } else {
                    new_ppy
                };
                if input.billing_model == BillingModel::MonthlyOnBalance
                    && !input.partial_months.period_length_is_by_days()
                {
                    let (_, r_m, trans) = mob_period_rate_plan(
                        &rate_timeline,
                        rates,
                        effective_base_rate_m,
                        from_d,
                        to_d,
                        false,
                        None,
                    );
                    Ok(accrue_across_rates_and_anchors(
                        bal,
                        from_d,
                        to_d,
                        r_m,
                        &trans,
                        input.convention,
                        input.rounding_mode,
                        effective_anchor_opt,
                        &anchor_schedule.borrow(),
                        eff_ppy,
                        None,
                        None,
                    )?
                    .0)
                } else {
                    Ok(accrue_across_rates_and_anchors(
                        bal,
                        from_d,
                        to_d,
                        effective_base_rate_m,
                        rates,
                        input.convention,
                        input.rounding_mode,
                        effective_anchor_opt,
                        &anchor_schedule.borrow(),
                        eff_ppy,
                        None,
                        None,
                    )?
                    .0)
                }
            };
            let amortized_interest_at = |rates: &[(Ymd, i64)], bal: i64, from_d: Ymd, to_d: Ymd, is_first: bool| match &cut {
                Some(cut) if is_first => cut.interest(to_d, |b, from, to| freq_interest_at(rates, b, from, to, true)),
                _ => freq_interest_at(rates, bal, from_d, to_d, is_first),
            };
            let freq_period_interest_by_days = |bal: i64, from_d: Ymd, to_d: Ymd, is_first: bool| {
                amortized_interest_at(&earlier_rates, bal, from_d, to_d, is_first)
            };
            let sim_freq = |due_list: &[Ymd], pmt_c: i64| -> Result<i64, String> {
                let mut sb = freq_prin;
                let mut si_rem = freq_int;
                let mut s_sa = sa_cents;
                let mut prev = freq_first_prev;
                let mut last_pmt = 0i64;
                for (i, &due_d) in due_list.iter().enumerate() {
                    let p_int = if sb <= 0
                        || (input.billing_model == BillingModel::MonthlyOnBalance
                            && due_d <= interest_charged_to.get())
                    {
                        0
                    } else if input.billing_model == BillingModel::MonthlyOnBalance
                        && !(i == 0 && mob_first_freq_by_days)
                    {
                        let p_ppy = if i == 0 { first_mob_ppy } else { new_ppy };
                        let num = (sb as i128) * (freq_rate_m as i128);
                        let den = (p_ppy as i128) * 1_000_000i128;
                        i128_to_i64_checked(round_rational(num, den, input.rounding_mode), "freqMobInt")?
                    } else if input.billing_model == BillingModel::DailySimpleInterest {
                        let eff_from = prev.max(dsi_accrued_through);
                        if due_d <= eff_from {
                            0
                        } else {
                            freq_period_interest_by_days(sb, eff_from, due_d, i == 0)?
                        }
                    } else {
                        freq_period_interest_by_days(sb, prev, due_d, i == 0)?
                    };
                    si_rem = checked_add_i64(si_rem, p_int, "freqIntRem")?;
                    let need = checked_add_i64(checked_add_i64(sb, s_sa, "freqNeed")?, si_rem, "freqNeed")?;
                    if i + 1 == due_list.len() || pmt_c >= need {
                        last_pmt = need;
                        break;
                    }
                    let pi = pmt_c.min(si_rem);
                    si_rem -= pi;
                    let rem1 = pmt_c - pi;
                    let pp = rem1.min(sb);
                    sb -= pp;
                    let rem2 = rem1 - pp;
                    let psa = rem2.min(s_sa);
                    s_sa -= psa;
                    last_pmt = pmt_c;
                    prev = due_d;
                }
                Ok(last_pmt)
            };

            let (new_due_dates, solved_pmt) = if let Some(n) = fe.payments {
                if n > max_rem {
                    return Err(format!(
                        "FREQUENCY '{}' total payments {} exceed {} limit",
                        fe.id,
                        keep_len + n as usize,
                        new_freq.max_payments()
                    ));
                }
                let dts = build_n_dates(n);
                let pmt = if let Some(pc_c) = fe.payment_cents {
                    pc_c
                } else if fe.payment_rule == TermChangePaymentRule::Keep {
                    (*cur_reg_pmt).max(1)
                } else if freq_prin == 0 && freq_int == 0 {
                    0
                } else {
                    let gap = |p: i64| -> Result<i64, String> {
                        Ok(sim_freq(&dts, p)? - sa_cents - p)
                    };
                    let mut lo = 0i64;
                    let mut hi = (freq_prin + freq_int).max(1).saturating_mul(2).min(MAX_MONETARY_CENTS);
                    while hi < MAX_MONETARY_CENTS && gap(hi)? > 0 {
                        hi = hi.saturating_mul(2).min(MAX_MONETARY_CENTS);
                    }
                    while hi - lo > 1 {
                        let mid = lo + (hi - lo) / 2;
                        if gap(mid)? > 0 { lo = mid; } else { hi = mid; }
                    }
                    if gap(lo)?.abs() < gap(hi)?.abs() { lo } else { hi }.max(1)
                };
                (dts, pmt)
            } else if fe.payment_cents.is_some() || fe.payment_rule == TermChangePaymentRule::Keep {
                let pmt = fe.payment_cents.unwrap_or(*cur_reg_pmt).max(1);
                let mut dts = Vec::new();
                let mut sb = freq_prin;
                let mut si_rem = freq_int;
                let mut prev = freq_first_prev;
                let mut k = 0u32;
                while (sb > 0 || si_rem > 0) && k < max_rem {
                    let due_d = if k == 0 {
                        fe.first_due
                    } else if new_freq == PaymentFrequency::Monthly {
                        fe.first_due.add_months(k as i32, Some(new_anchor))
                    } else {
                        next_due_date_after(prev, new_freq, new_anchor, new_sm_pair)
                    };
                    let p_int = if sb <= 0
                        || (input.billing_model == BillingModel::MonthlyOnBalance
                            && due_d <= interest_charged_to.get())
                    {
                        0
                    } else if input.billing_model == BillingModel::MonthlyOnBalance
                        && !(k == 0 && mob_first_freq_by_days)
                    {
                        let p_ppy = if k == 0 { first_mob_ppy } else { new_ppy };
                        let num = (sb as i128) * (freq_rate_m as i128);
                        let den = (p_ppy as i128) * 1_000_000i128;
                        i128_to_i64_checked(round_rational(num, den, input.rounding_mode), "freqMobInt")?
                    } else if input.billing_model == BillingModel::DailySimpleInterest {
                        let eff_from = prev.max(dsi_accrued_through);
                        if due_d <= eff_from {
                            0
                        } else {
                            freq_period_interest_by_days(sb, eff_from, due_d, k == 0)?
                        }
                    } else {
                        freq_period_interest_by_days(sb, prev, due_d, k == 0)?
                    };
                    si_rem = checked_add_i64(si_rem, p_int, "freqIntRem")?;
                    dts.push(due_d);
                    if pmt >= checked_add_i64(sb, si_rem, "freqKeepNeed")? {
                        sb = 0;
                        si_rem = 0;
                    } else {
                        let pi = pmt.min(si_rem);
                        si_rem -= pi;
                        let pp = (pmt - pi).min(sb);
                        sb -= pp;
                    }
                    prev = due_d;
                    k += 1;
                }
                if dts.is_empty() {
                    dts.push(fe.first_due);
                }
                (dts, pmt)
            } else {
                // Default RECALCULATE without explicit payments: fit as many new-frequency periods up to prior maturity.
                let mut dts = Vec::new();
                let mut prev = fe.first_due;
                dts.push(prev);
                let mut k = 1u32;
                while k < max_rem {
                    let next_d = if new_freq == PaymentFrequency::Monthly {
                        fe.first_due.add_months(k as i32, Some(new_anchor))
                    } else {
                        next_due_date_after(prev, new_freq, new_anchor, new_sm_pair)
                    };
                    if next_d > old_last_due {
                        break;
                    }
                    dts.push(next_d);
                    prev = next_d;
                    k += 1;
                }
                let pmt = if freq_prin == 0 && freq_int == 0 {
                    0
                } else {
                    let gap = |p: i64| -> Result<i64, String> {
                        Ok(sim_freq(&dts, p)? - sa_cents - p)
                    };
                    let mut lo = 0i64;
                    let mut hi = (freq_prin + freq_int).max(1).saturating_mul(2).min(MAX_MONETARY_CENTS);
                    while hi < MAX_MONETARY_CENTS && gap(hi)? > 0 {
                        hi = hi.saturating_mul(2).min(MAX_MONETARY_CENTS);
                    }
                    while hi - lo > 1 {
                        let mid = lo + (hi - lo) / 2;
                        if gap(mid)? > 0 { lo = mid; } else { hi = mid; }
                    }
                    if gap(lo)?.abs() < gap(hi)?.abs() { lo } else { hi }.max(1)
                };
                (dts, pmt)
            };

            let n_new = new_due_dates.len();
            let mut sb = freq_prin;
            let mut rem_sa = sa_cents;
            let mut si_rem = freq_int;
            let mut prev = freq_first_prev;
            for (j, &due_d) in new_due_dates.iter().enumerate() {
                let p_int = if sb <= 0
                    || (input.billing_model == BillingModel::MonthlyOnBalance
                        && due_d <= interest_charged_to.get())
                {
                    0
                } else if input.billing_model == BillingModel::MonthlyOnBalance {
                    // The rate of the period's first day counts for the whole period; only a stop of interest cuts it.
                    let (cut, base_m, rates) = mob_period_rate_plan(
                        &rate_timeline,
                        &rate_overrides_m,
                        effective_base_rate_m,
                        prev,
                        due_d,
                        input.partial_months.period_length_is_by_days(),
                        None,
                    );
                    let p_ppy = if j == 0 { first_mob_ppy } else { new_ppy };
                    if cut || (j == 0 && mob_first_freq_by_days) {
                        let p_freq = if j == 0 && first_keeps_old_freq { old_freq } else { new_freq };
                        let p_anc = if j == 0 && first_keeps_old_freq { old_anchor } else { new_anchor };
                        let p_pair = if j == 0 && first_keeps_old_freq { old_sm_pair } else { new_sm_pair };
                        let wps = mob_whole_period_share_at(
                            prev,
                            due_d,
                            prev,
                            due_d,
                            p_freq,
                            p_anc,
                            p_pair,
                            j == 0 && mob_first_freq_by_days,
                            rate_timeline.has_suspension_in(prev, due_d),
                        );
                        mob_accrue_across_rates_and_anchors(
                            sb,
                            prev,
                            due_d,
                            base_m,
                            &rates,
                            input.convention,
                            input.rounding_mode,
                            effective_anchor_opt,
                            &anchor_schedule.borrow(),
                            p_ppy,
                            wps,
                            None,
                            None,
                        )?
                        .0
                    } else {
                        let num = (sb as i128) * (base_m as i128);
                        let den = (p_ppy as i128) * 1_000_000i128;
                        i128_to_i64_checked(round_rational(num, den, input.rounding_mode), "freqMobInt")?
                    }
                } else if input.billing_model == BillingModel::DailySimpleInterest {
                    let eff_from = prev.max(dsi_accrued_through);
                    if due_d <= eff_from {
                        0
                    } else {
                        freq_interest_at(&rate_overrides_m, sb, eff_from, due_d, j == 0)?
                    }
                } else {
                    // What a bill asks follows the rates really in force on its days, as in `MODIFY`.
                    amortized_interest_at(&rate_overrides_m, sb, prev, due_d, j == 0)?
                };
                if j == 0 && mob_first_freq_by_days {
                    mob_forced_by_days.borrow_mut().insert((keep_len + 1) as u32);
                } else if j == 0 {
                    mob_forced_by_days.borrow_mut().remove(&((keep_len + 1) as u32));
                }
                let tot_i = checked_add_i64(si_rem, p_int, "freqSchedInt")?;
                let (si, sp, sb_used) = if j + 1 == n_new {
                    si_rem = 0;
                    let sa_now = rem_sa;
                    rem_sa = 0;
                    (tot_i, checked_add_i64(sb, sa_now, "freqFinalPrin")?, sb)
                } else {
                    let ib = tot_i.min(solved_pmt);
                    si_rem = tot_i - ib;
                    let pb = (solved_pmt - ib).min(sb);
                    let sa_now = if sb == pb {
                        (solved_pmt - ib - pb).min(rem_sa)
                    } else {
                        0
                    };
                    rem_sa -= sa_now;
                    (ib, checked_add_i64(pb, sa_now, "freqPrinPlusSa")?, pb)
                };
                let td = checked_add_i64(si, sp, "freqTotalDue")?;
                let closing = (sb - sb_used).max(0);
                let open_d = if input.pre_bill_days > 0 {
                    let sh = due_d.add_days(-(input.pre_bill_days as i64));
                    if sh < prev { prev } else { sh }
                } else {
                    due_d
                };
                bd_list.push((open_d, due_d));
                // #186 Case 3: Carry unbilled interest forward so `AMORTIZED` includes it in payoff.
                dc_list.push(if amortized { si_rem } else { 0 });
                nb_list.push(0);
                ae_list.push(0);
                pa_list.push(if j == 0 && first_keeps_old_freq { old_anchor } else { new_anchor });
                io_flags.push(false);
                skipped_month_int.borrow_mut().push(0);
                period_freqs_cell.borrow_mut().push(if j == 0 && first_keeps_old_freq { old_freq } else { new_freq });
                period_sm_pairs_cell.borrow_mut().push(if j == 0 && first_keeps_old_freq { old_sm_pair } else { new_sm_pair });
                bill_period_accrued_by_due.borrow_mut().insert(due_d, p_int);
                let bill_rate_m = rate_timeline.effective_rate_at(prev);
                b_list.push(ServicingBill {
                    bill_no: (keep_len + j + 1) as u32,
                    period_start: prev.to_iso(),
                    open_date: open_d.to_iso(),
                    due_date: due_d.to_iso(),
                    annual_rate_bps: (bill_rate_m + 50) / 100,
                    annual_rate_pct: (bill_rate_m as f64) / 10_000.0,
                    opening_balance_cents: sb,
                    balance_mod_cents: 0,
                    scheduled_interest_cents: si,
                    scheduled_fees_cents: 0,
                    scheduled_principal_cents: sp,
                    total_due_cents: td,
                    paid_interest_cents: 0,
                    paid_fees_cents: 0,
                    paid_principal_cents: 0,
                    total_paid_cents: 0,
                    remaining_due_cents: td,
                    closing_balance_cents: closing,
                    status: "UPCOMING".into(),
                    days_past_due: 0,
                    split_payment: false,
                    payments: Vec::new(),
                    change_ids: vec![fe.id.clone()],
                    late_fee_credit_cents: 0,
                });
                sb = closing;
                prev = due_d;
            }
            *cur_reg_pmt = solved_pmt;
            if frequency_events.get(*f_idx).is_none_or(|e| e.eff > fe.eff) {
                if let Some(od) = open_def_ref.as_deref() {
                    opening_deferred_int_cell.set(*od);
                }
                apply_later_changes(
                    fe.eff,
                    keep_len,
                    if amortized { freq_prin } else { prin },
                    *unpaid_int,
                    if input.billing_model == BillingModel::DailySimpleInterest {
                        freq_first_prev.max(dsi_accrued_through)
                    } else {
                        freq_first_prev
                    },
                    sa_cents,
                    solved_pmt,
                    b_list,
                    bd_list,
                    dc_list,
                    nb_list,
                    ae_list,
                    pa_list,
                    io_flags,
                    post_anc,
                    sm_pair,
                )?;
            }
            last_due_cell.set(bd_list.last().map(|&(_, d)| d));
        }
        Ok(applied_any)
    };

    let fees_last_outside_io = !input.fees_count_toward_delinquency
        && input.allocation_strategy == AllocationStrategy::CustomOrder
        && !input.custom_waterfall.is_empty()
        && !input.custom_waterfall.first().is_some_and(|b| b == "FEES");
    let allow_io_pull_back = matches!(
        input.allocation_strategy,
        AllocationStrategy::Fifo | AllocationStrategy::CustomOrder
    );
    let bill_gap_credits: std::cell::RefCell<Vec<BillGapCreditRecord>> =
        std::cell::RefCell::new(Vec::new());
    let non_slice_credits_for = |b_list: &[ServicingBill]| -> Vec<i64> {
        let mut out: Vec<i64> = b_list.iter().map(|b| b.late_fee_credit_cents.max(0)).collect();
        for rec in bill_gap_credits.borrow().iter() {
            if !rec.is_fee {
                if let Some(bi) = b_list.iter().position(|b| b.bill_no == rec.bill_no) {
                    let add = rec.ci.saturating_add(rec.cp).saturating_add(rec.cf).max(0);
                    out[bi] = out[bi].saturating_add(add);
                }
            }
        }
        out
    };

    // Issue #97 & #119: Refresh DSI or AMORTIZED interest-only bills from actual principal timeline
    // (after extra principal, balance modifications, capitalization, or forgiveness), preserving waiting
    // skip interest (`NEXT_BILL` / `NEXT_PAYMENTS`) and moving any overpaid IO cash onto later bills.
    let refresh_io_bills = |prin_tl: &[(Ymd, i64)],
                            changed_at: Option<Ymd>,
                            use_opening_balance_at_start: bool,
                            b_list: &mut [ServicingBill],
                            bd_list: &[(Ymd, Ymd)],
                            dc_list: &mut [i64],
                            nb_list: &mut [i64],
                            ae_list: &mut [i64],
                            io_flags: &[bool],
                            pa_list: &[u8]|
     -> Result<i64, String> {
        let by_rule = !use_opening_balance_at_start;
        let touched = by_rule && !(io_taken_off.borrow().is_empty() && io_closed.borrow().is_empty());
        if active_io_periods == 0 || (prin_tl.len() <= 1 && !touched) {
            return Ok(0);
        }
        for idx in onboarding_unpaid_count..b_list.len() {
            if !io_flags.get(idx).copied().unwrap_or(false) {
                continue;
            }
            let period = b_list[idx].bill_no;
            let due_d = bd_list[idx].1;
            if changed_at.is_some_and(|cd| due_d <= cd) {
                continue;
            }
            let p_start = Ymd::parse(&b_list[idx].period_start).unwrap_or(schedule_start);
            if due_d <= p_start {
                continue;
            }
            let anc_opt = if input.convention == DayCountConvention::Thirty360Us {
                effective_anchor_opt
            } else if use_anchor_for_conv {
                Some(pa_list.get(idx).copied().unwrap_or(effective_first_anchor))
            } else {
                None
            };
            let open_p = prin_tl
                .iter()
                .rev()
                .find(|(d, _)| *d <= p_start)
                .map(|(_, p)| *p)
                .unwrap_or(initial_balance);
            // #145 Small #8: On the first post-handoff IO bill after a mid-month handoff, preserve
            // the pre-handoff stub interest and only accrue post-handoff `[opening.asOf, due)`.
            let mid_handoff = if idx == onboarding_unpaid_count {
                opening_parsed.as_ref().and_then(|po| {
                    if po.as_of <= p_start || po.as_of >= due_d {
                        return None;
                    }
                    let pre_stub = if input.billing_model == BillingModel::DailySimpleInterest {
                        let ub_int: i64 = po
                            .op
                            .unpaid_bills
                            .iter()
                            .map(|ub| ub.remaining_interest_cents.unwrap_or(ub.remaining_cents))
                            .sum();
                        po.op
                            .current_period_unpaid_interest_cents
                            .unwrap_or_else(|| (po.op.unpaid_interest_cents - ub_int).max(0))
                    } else {
                        po.op.accrued_since_due_date_cents
                    };
                    if pre_stub > 0 {
                        Some((po.as_of, pre_stub, po.op.principal_cents))
                    } else {
                        None
                    }
                })
            } else {
                None
            };
            let mut cur_p = if let Some((hd, _, post_handoff_prin)) = mid_handoff {
                prin_tl
                    .iter()
                    .rev()
                    .find(|(d, _)| *d <= hd)
                    .map(|(_, p)| *p)
                    .unwrap_or(post_handoff_prin)
            } else {
                open_p
            };
            let mut cur_d = mid_handoff.map_or(p_start, |(hd, _, _)| hd);
            let mut period_int = mid_handoff.map_or(0i64, |(_, pre, _)| pre);
            for &(pd, np) in prin_tl {
                if pd > cur_d && pd < due_d {
                    if cur_p > 0 {
                        let (seg_i, _) = accrue_across_rates_and_anchors(
                            cur_p,
                            cur_d,
                            pd,
                            effective_base_rate_m,
                            &rate_overrides_m,
                            input.convention,
                            input.rounding_mode,
                            anc_opt,
                            &anchor_schedule.borrow(),
                            ppy_u32,
                            None,
                            None,
                        )?;
                        period_int = checked_add_i64(period_int, seg_i, "ioBillInt")?;
                    }
                    cur_d = pd;
                    cur_p = np;
                } else if pd == cur_d {
                    cur_p = np;
                }
            }
            if due_d > cur_d && cur_p > 0 {
                let (tail_i, _) = accrue_across_rates_and_anchors(
                    cur_p,
                    cur_d,
                    due_d,
                    effective_base_rate_m,
                    &rate_overrides_m,
                    input.convention,
                    input.rounding_mode,
                    anc_opt,
                    &anchor_schedule.borrow(),
                    ppy_u32,
                    None,
                    None,
                )?;
                period_int = checked_add_i64(period_int, tail_i, "ioBillInt")?;
            }
            if use_opening_balance_at_start {
                if skipped_set.borrow().contains(&period) {
                    let old_own = skipped_month_int
                        .borrow()
                        .get(idx)
                        .copied()
                        .unwrap_or(period_int);
                    let delta = period_int - old_own;
                    if let Some(own) = skipped_month_int.borrow_mut().get_mut(idx) {
                        *own = period_int;
                    }
                    if delta != 0 {
                        match skip_rule_of_pno(period) {
                            SkipInterestRule::Waived => {}
                            SkipInterestRule::NextBill | SkipInterestRule::NextPayments => {
                                let is_next_bill = matches!(skip_rule_of_pno(period), SkipInterestRule::NextBill);
                                let mut first_after: Option<usize> = None;
                                for j in idx..b_list.len() {
                                    if j > idx && !skipped_set.borrow().contains(&b_list[j].bill_no) {
                                        first_after = Some(j);
                                        break;
                                    }
                                    if is_next_bill {
                                        nb_list[j] = (nb_list[j] + delta).max(0);
                                    } else {
                                        dc_list[j] = (dc_list[j] + delta).max(0);
                                    }
                                }
                                if let Some(fa) = first_after {
                                    let mut carry = dc_list[fa - 1].saturating_add(nb_list[fa - 1]);
                                    for j in fa..b_list.len() {
                                        if j + 1 == b_list.len() || io_flags.get(j).copied().unwrap_or(false) {
                                            break;
                                        }
                                        if skipped_set.borrow().contains(&b_list[j].bill_no) {
                                            let own_skip = skipped_month_int.borrow().get(j).copied().unwrap_or(0);
                                            if matches!(skip_rule_of_pno(b_list[j].bill_no), SkipInterestRule::NextPayments) {
                                                dc_list[j] = carry.saturating_add(own_skip);
                                            } else {
                                                dc_list[j] = carry;
                                            }
                                            carry = dc_list[j].saturating_add(nb_list[j]);
                                        } else {
                                            let own_j = bill_period_accrued_by_due
                                                .borrow()
                                                .get(&bd_list[j].1)
                                                .copied()
                                                .unwrap_or(0);
                                            let new_dc = (carry.saturating_add(own_j) - b_list[j].scheduled_interest_cents).max(0);
                                            if new_dc == dc_list[j] && nb_list[j] == 0 {
                                                break;
                                            }
                                            dc_list[j] = new_dc;
                                            carry = new_dc.saturating_add(nb_list[j]);
                                        }
                                    }
                                }
                            }
                            SkipInterestRule::AtEnd => {
                                for j in idx..b_list.len() {
                                    if j + 1 < b_list.len() {
                                        ae_list[j] = (ae_list[j] + delta).max(0);
                                    } else {
                                        let fb = &mut b_list[j];
                                        fb.scheduled_interest_cents =
                                            (fb.scheduled_interest_cents + delta).max(0);
                                        fb.total_due_cents = (fb.total_due_cents + delta).max(0);
                                        fb.remaining_due_cents =
                                            (fb.total_due_cents - fb.total_paid_cents).max(0);
                                    }
                                }
                            }
                        }
                    }
                    let is_last_io = idx + 1 == b_list.len();
                    let period_mods: Vec<(Ymd, i64)> = bal_mods_as_of_snapshot
                        .iter()
                        .copied()
                        .filter(|&(md, _)| md >= p_start && (md < due_d || (is_last_io && md == due_d)))
                        .collect();
                    let (_, unabsorbed_mods) = split_period_mods(&period_mods, b_list[idx].balance_mod_cents);
                    let same_day_bm: i64 = unabsorbed_mods
                        .iter()
                        .filter(|&&(md, _)| md == p_start)
                        .map(|&(_, a)| a)
                        .sum();
                    b_list[idx].opening_balance_cents = (open_p - same_day_bm).max(0);
                    b_list[idx].closing_balance_cents = cur_p;
                    continue;
                }
                if io_closed.borrow().contains(&period) {
                    continue;
                }
                let carry_prev = if idx > 0 {
                    checked_add_i64(
                        dc_list.get(idx - 1).copied().unwrap_or(0),
                        nb_list.get(idx - 1).copied().unwrap_or(0),
                        "ioBillCarry",
                    )?
                } else {
                    checked_add_i64(
                        opening_deferred_int_cell.get(),
                        opening_next_bill_int,
                        "ioBillCarry",
                    )?
                };
                period_int = checked_add_i64(period_int, carry_prev, "ioBillInt")?;
                let taken = io_taken_off.borrow().get(&period).copied().unwrap_or(0);
                period_int = (period_int - taken).max(0);
            } else {
                if let Some(own) = skipped_month_int.borrow_mut().get_mut(idx) {
                    *own = period_int;
                }
                if skipped_set.borrow().contains(&period) || io_closed.borrow().contains(&period) {
                    continue;
                }
                period_int = io_asks(idx, b_list, io_flags).0;
            }
            let is_last_io = idx + 1 == b_list.len();
            let b = &mut b_list[idx];
            if use_opening_balance_at_start {
                let period_mods: Vec<(Ymd, i64)> = bal_mods_as_of_snapshot
                    .iter()
                    .copied()
                    .filter(|&(md, _)| md >= p_start && (md < due_d || (is_last_io && md == due_d)))
                    .collect();
                let (_, unabsorbed_mods) = split_period_mods(&period_mods, b.balance_mod_cents);
                let same_day_bm: i64 = unabsorbed_mods
                    .iter()
                    .filter(|&&(md, _)| md == p_start)
                    .map(|&(_, a)| a)
                    .sum();
                b.opening_balance_cents = (open_p - same_day_bm).max(0);
                b.closing_balance_cents = cur_p;
            } else {
                // #194: `cur_p` already reflects advances up to now; only later advances stay next to it.
                b.balance_mod_cents = bal_mods_as_of_snapshot
                    .iter()
                    .filter(|&&(md, _)| md >= p_start && (md < due_d || (is_last_io && md == due_d)))
                    .filter(|&&(md, _)| !prin_tl.iter().any(|&(d, _)| d >= md))
                    .map(|&(_, a)| a)
                    .fold(0i64, i64::saturating_add);
                b.opening_balance_cents = cur_p;
                b.closing_balance_cents = cur_p;
            }
            b.scheduled_interest_cents = period_int;
            b.scheduled_principal_cents = 0;
            let td = if input.fees_count_toward_delinquency {
                checked_add_i64(period_int, b.scheduled_fees_cents, "ioBillTotalDue")?
            } else {
                period_int
            };
            b.total_due_cents = td;
            b.remaining_due_cents = (td - b.total_paid_cents).max(0);
        }
        let nsc = non_slice_credits_for(b_list);
        Ok(rebalance_io_bills(
            b_list,
            io_flags,
            onboarding_unpaid_count,
            allow_io_pull_back,
            input.fees_count_toward_delinquency,
            fees_last_outside_io,
            &nsc,
        ))
    };

    // Helper for Issue #48 (FTC 16 CFR § 444.4): dated fee cash fills ONLY a gap the fee itself created
    // on bills already due (or on the single next future bill if this payment was large enough to cover it in full),
    // and NEVER carries leftover fee cash onto a later bill!
    // Returns the total interest cents credited across bills (used by AMORTIZED to retain pushed-out interest, #119).
    let paid_ahead_for_refund = |linked_id: Option<&str>| -> bool {
        if let Some(lid) = linked_id {
            if let Some(d) = input.deposits.iter().find(|d| d.id == lid) {
                return match d.excess_to {
                    Some(DepositExcessPolicy::NextBills) => true,
                    Some(DepositExcessPolicy::Principal) => false,
                    None => !input.convert_excess_to_principal,
                };
            }
        }
        !input.convert_excess_to_principal
    };
    let late_fee_credits: std::cell::RefCell<Vec<(String, Ymd, u32, i64)>> =
        std::cell::RefCell::new(Vec::new());
    let credit_dated_fee_gaps = |dep_id: &str,
                                 eff: Ymd,
                                 net_cash: i64,
                                 dated_fees_paid: i64,
                                 added_interest_paid: i64,
                                 rem_before: &[i64],
                                 order: &[usize],
                                 b_list: &mut [ServicingBill],
                                 bd_list: &[(Ymd, Ymd)]|
     -> Result<i64, String> {
        let mut fee_credit = if input.fees_count_toward_delinquency {
            0
        } else {
            dated_fees_paid.max(0)
        };
        let mut int_credit = added_interest_paid.max(0);
        if fee_credit <= 0 && int_credit <= 0 {
            return Ok(0);
        }
        // #182: Respect applyTo restrictions when added-interest credit spills onto upcoming bills.
        let pays_principal = input
            .deposits
            .iter()
            .find(|d| d.id == dep_id)
            .is_none_or(|d| d.apply_to.is_empty() || d.apply_to.iter().any(|b| b == "PRINCIPAL"));
        let mut credited_int = 0i64;
        let due_rem_before_total: i64 = b_list
            .iter()
            .enumerate()
            .filter(|&(i, _)| bd_list[i].1 <= eff)
            .map(|(i, _)| rem_before[i])
            .fold(0i64, i64::saturating_add);
        let cash_after_due = (net_cash - due_rem_before_total).max(0);
        for &bi in order {
            let rem_cred = checked_add_i64(fee_credit, int_credit, "billGapCreditCents")?;
            if rem_cred <= 0 {
                break;
            }
            let due_y = bd_list[bi].1;
            let b = &mut b_list[bi];
            // #182: Apply restricted fee credit FIRST (Issue #66: only due bills or the first unpaid
            // upcoming bill when cash covers it), then apply added-interest credit across subsequent
            // bills because added interest is not due before the final bill (#167).
            let fee_can_credit = due_y <= eff || (rem_before[bi] > 0 && cash_after_due >= rem_before[bi]);
            let from_fee = if fee_can_credit {
                fee_credit.min(b.remaining_due_cents)
            } else {
                0
            };
            let room_for_int = (b.remaining_due_cents - from_fee).max(0);
            let from_int = int_credit.min(if pays_principal {
                room_for_int
            } else {
                room_for_int.min((b.scheduled_interest_cents - b.paid_interest_cents).max(0))
            });
            let take = checked_add_i64(from_fee, from_int, "billGapTakeCents")?;
            if take > 0 {
                let i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                let p_rem = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                let ci = take.min(i_rem);
                let cp = (take - ci).min(p_rem);
                let cf = take - ci - cp;
                b.paid_interest_cents = checked_add_i64(b.paid_interest_cents, ci, "paidInterestCents")?;
                b.paid_principal_cents = checked_add_i64(b.paid_principal_cents, cp, "paidPrincipalCents")?;
                b.paid_fees_cents = checked_add_i64(b.paid_fees_cents, cf, "paidFeesCents")?;
                b.total_paid_cents = checked_add_i64(b.total_paid_cents, take, "billTotalPaidCents")?;
                if from_fee > 0 {
                    b.late_fee_credit_cents =
                        checked_add_i64(b.late_fee_credit_cents, from_fee, "lateFeeCreditCents")?;
                    late_fee_credits
                        .borrow_mut()
                        .push((dep_id.to_string(), eff, b.bill_no, from_fee));
                }
                let f_ci = from_fee.min(ci);
                let f_cp = (from_fee - f_ci).min(cp);
                let f_cf = from_fee - f_ci - f_cp;
                if from_fee > 0 {
                    bill_gap_credits.borrow_mut().push(BillGapCreditRecord {
                        deposit_id: dep_id.to_string(),
                        bill_no: b.bill_no,
                        is_fee: true,
                        ci: f_ci,
                        cp: f_cp,
                        cf: f_cf,
                    });
                }
                if from_int > 0 {
                    bill_gap_credits.borrow_mut().push(BillGapCreditRecord {
                        deposit_id: dep_id.to_string(),
                        bill_no: b.bill_no,
                        is_fee: false,
                        ci: ci - f_ci,
                        cp: cp - f_cp,
                        cf: cf - f_cf,
                    });
                }
                b.remaining_due_cents = (b.remaining_due_cents - take).max(0);
                credited_int = checked_add_i64(credited_int, ci, "feePushedIntCents")?;
                fee_credit -= from_fee;
                int_credit -= from_int;
            }
            if due_y > eff && rem_before[bi] > 0 {
                // Issue #66: look ONLY at the first upcoming bill that was unpaid before this deposit
                // (whether or not this deposit already paid it in full). Never carry fee cash onto a later bill!
                // #182: zero `fee_credit` so added-interest credit may continue to subsequent bills.
                fee_credit = 0;
            }
        }
        Ok(credited_int)
    };

    // 2. Apply deposits chronologically (respecting as_known_on, returnedDate, applyTo, earlyInstallments, waterfallScope)
    let mut indexed_deposits: Vec<(Ymd, usize, &ServicingDeposit)> = Vec::new();
    for (idx, dep) in input.deposits.iter().enumerate() {
        if !event_known_on(&dep.entered_date, as_known_on)? {
            continue;
        }
        let eff = Ymd::parse(&dep.effective_date)
            .ok_or_else(|| format!("Invalid deposit date for {}: {}", dep.id, dep.effective_date))?;
        if !(0..=MAX_MONETARY_CENTS).contains(&dep.amount_cents) {
            return Err(format!(
                "Deposit {} amount must be 0..{}",
                dep.id, MAX_MONETARY_CENTS
            ));
        }
        validate_bucket_list(&dep.apply_to, "deposit.applyTo")?;
        let mut dep_refund_sum_known = 0i64;
        for r in &dep.refunds {
            if Ymd::parse(&r.effective_date).is_none() {
                return Err(format!(
                    "Invalid refund date for {} on deposit {}: {}",
                    r.id, dep.id, r.effective_date
                ));
            }
            if !(0..=MAX_MONETARY_CENTS).contains(&r.amount_cents) {
                return Err(format!(
                    "Refund {} on deposit {} amount must be 0..{}",
                    r.id, dep.id, MAX_MONETARY_CENTS
                ));
            }
            // Issue #76: reject refunds whose combined total exceeds the deposit amount
            if event_known_on(&r.entered_date, as_known_on)? {
                dep_refund_sum_known =
                    checked_add_i64(dep_refund_sum_known, r.amount_cents, "depositRefundSumCents")?;
                if dep_refund_sum_known > dep.amount_cents {
                    return Err(format!(
                        "Refunds on deposit {} ({}¢) exceed deposit amount ({}¢)",
                        dep.id, dep_refund_sum_known, dep.amount_cents
                    ));
                }
            }
        }
        if let Some(rd_str) = &dep.returned_date {
            if !rd_str.trim().is_empty() && Ymd::parse(rd_str).is_none() {
                return Err(format!("Invalid returnedDate on deposit {}: {}", dep.id, rd_str));
            }
        }
        if let Some(red_str) = &dep.return_entered_date {
            if !red_str.trim().is_empty() && Ymd::parse(red_str).is_none() {
                return Err(format!(
                    "Invalid returnEnteredDate on deposit {}: {}",
                    dep.id, red_str
                ));
            }
        }
        if opening_parsed.is_none() && eff < start && eff <= snapshot && dep.active && !dep.is_adhoc_refund {
            warnings.push(ServicingWarning {
                code: "PAYMENT_BEFORE_START".into(),
                id: Some(dep.id.clone()),
                date: Some(eff.to_iso()),
                message: format!(
                    "Deposit '{}' effectiveDate {} precedes loan startDate {}.",
                    dep.id, eff, start
                ),
            });
        }
        indexed_deposits.push((eff, idx, dep));
    }
    indexed_deposits.sort_by_key(|(d, idx, _)| (*d, *idx));

    // #147: Separate forward-dated cash refunds (default CASH_REFUND with refund.effectiveDate >= dep.effectiveDate)
    // and standalone `isAdhocRefund` deposits so they execute chronologically on their own date without
    // back-dating interest or turning prior paid bills delinquent.
    struct ForwardCashRefund<'a> {
        eff: Ymd,
        idx: usize,
        refund: ServicingRefund,
        linked_dep_id: Option<String>,
        adhoc_dep: Option<&'a ServicingDeposit>,
    }
    let mut forward_refunds: Vec<ForwardCashRefund<'_>> = Vec::new();
    for &(dep_eff, idx, dep) in &indexed_deposits {
        let returned_as_of = deposit_returned_as_of(dep, snapshot, as_known_on)?;
        if !dep.active || returned_as_of || dep_eff > snapshot {
            continue;
        }
        if dep.is_adhoc_refund {
            if dep.amount_cents > 0 {
                forward_refunds.push(ForwardCashRefund {
                    eff: dep_eff,
                    idx,
                    refund: ServicingRefund {
                        id: dep.id.clone(),
                        effective_date: dep_eff.to_iso(),
                        entered_date: dep.entered_date.clone(),
                        amount_cents: dep.amount_cents,
                        reason: dep.note.clone(),
                        mode: RefundMode::CashRefund,
                    },
                    linked_dep_id: None,
                    adhoc_dep: Some(dep),
                });
            }
            continue;
        }
        let mut backdated_sum = 0i64;
        for r in &dep.refunds {
            if !event_known_on(&r.entered_date, as_known_on)? {
                continue;
            }
            if let Some(rd) = Ymd::parse(&r.effective_date) {
                if rd <= snapshot && (r.mode == RefundMode::BackdatedReversal || rd <= dep_eff) {
                    backdated_sum = checked_add_i64(backdated_sum, r.amount_cents.max(0), "refundedCents")?;
                }
            }
        }
        let mut avail = (dep.amount_cents - backdated_sum).max(0);
        let mut dep_fwd: Vec<(Ymd, ServicingRefund)> = Vec::new();
        for r in &dep.refunds {
            if !event_known_on(&r.entered_date, as_known_on)? {
                continue;
            }
            if let Some(rd) = Ymd::parse(&r.effective_date) {
                if rd <= snapshot && r.mode == RefundMode::CashRefund && rd > dep_eff {
                    dep_fwd.push((rd, r.clone()));
                }
            }
        }
        dep_fwd.sort_by_key(|&(d, _)| d);
        for (rd, r) in dep_fwd {
            let amt = r.amount_cents.max(0).min(avail);
            avail -= amt;
            if amt > 0 {
                let mut rc = r;
                rc.amount_cents = amt;
                forward_refunds.push(ForwardCashRefund {
                    eff: rd,
                    idx,
                    refund: rc,
                    linked_dep_id: Some(dep.id.clone()),
                    adhoc_dep: None,
                });
            }
        }
    }
    forward_refunds.sort_by_key(|ev| (ev.eff, ev.idx));
    let mut processed_fwd_refund = vec![false; forward_refunds.len()];
    // #183: Queue entry for chronological `earlyInstallments: ON_DUE_DATE` processing. The queue is kept in reverse order of
    // `(exec_date, seq)`: the next payment is the last entry, so taking it doesn't search or move the others.
    struct QueuedDeposit<'a> {
        exec_date: Ymd,
        orig_eff: Ymd,
        seq: usize,
        dep: &'a ServicingDeposit,
        was_held: bool,
        initial_refund_counted: bool,
        refunded_as_of: i64,
        active_refunds_as_of: Vec<ServicingRefund>,
        returned_as_of: bool,
    }
    fn park_deposit<'a>(queue: &mut Vec<QueuedDeposit<'a>>, q: QueuedDeposit<'a>) {
        let at = queue.partition_point(|x| (x.exec_date, x.seq) > (q.exec_date, q.seq));
        queue.insert(at, q);
    }
    let init_dep_queue = || -> Vec<QueuedDeposit<'_>> {
        indexed_deposits
            .iter()
            .rev()
            .map(|&(d, idx, dep)| QueuedDeposit {
                exec_date: d,
                orig_eff: d,
                seq: idx,
                dep,
                was_held: false,
                initial_refund_counted: false,
                refunded_as_of: 0,
                active_refunds_as_of: Vec::new(),
                returned_as_of: false,
            })
            .collect()
    };
    let on_due_date_mode = input.early_installments == EarlyInstallmentRule::OnDueDate;
    let try_refund_held_deposit = |rf_ev: &ForwardCashRefund<'_>,
                                   queue: &mut Vec<QueuedDeposit<'_>>,
                                   traces: &mut Vec<DepositAllocationTrace>,
                                   tot_ref: &mut i64,
                                   cur_prin: i64|
     -> Result<bool, String> {
        let Some(lid) = rf_ev.linked_dep_id.as_deref() else {
            return Ok(false);
        };
        let Some(qi) = queue.iter().position(|q| q.was_held && q.dep.id == lid) else {
            return Ok(false);
        };
        let amt = rf_ev.refund.amount_cents.max(0);
        queue[qi].refunded_as_of =
            checked_add_i64(queue[qi].refunded_as_of, amt, "refundedCents")?;
        *tot_ref = checked_add_i64(*tot_ref, amt, "totalRefundedCents")?;
        if !queue[qi]
            .active_refunds_as_of
            .iter()
            .any(|r| r.id == rf_ev.refund.id && r.effective_date == rf_ev.refund.effective_date)
        {
            queue[qi].active_refunds_as_of.push(rf_ev.refund.clone());
        }
        if (queue[qi].dep.amount_cents - queue[qi].refunded_as_of).max(0) == 0 {
            let q = queue.remove(qi);
            traces.push(DepositAllocationTrace {
                deposit_id: q.dep.id.clone(),
                effective_date: q.orig_eff.to_iso(),
                channel: q.dep.channel.clone(),
                note: q.dep.note.clone(),
                gross_amount_cents: q.dep.amount_cents,
                refunded_cents: q.refunded_as_of,
                net_applied_cents: 0,
                excess_to_principal_cents: 0,
                unallocated_excess_cents: 0,
                allocated_fees_cents: 0,
                allocated_interest_cents: 0,
                allocated_principal_cents: 0,
                loan_principal_before_cents: cur_prin,
                loan_principal_after_cents: cur_prin,
                bills_touched: Vec::new(),
                bill_allocations: Vec::new(),
                refunds: q.active_refunds_as_of,
                active: q.dep.active && !q.returned_as_of,
                applied_as_of_snapshot: true,
                held_until_due_date: None,
            });
        }
        Ok(true)
    };
    let wake_held_deposit = |queue: &mut [QueuedDeposit<'_>],
                             bills: &[ServicingBill],
                             bill_dates: &[(Ymd, Ymd)],
                             ref_d: Ymd|
     -> bool {
        let has_reopened_due = bills
            .iter()
            .zip(bill_dates.iter())
            .any(|(b, &(_, d))| d <= ref_d && b.remaining_due_cents > 0);
        if !has_reopened_due {
            return false;
        }
        if let Some(q) = queue
            .iter_mut()
            .filter(|q| q.was_held && q.exec_date > ref_d)
            .min_by_key(|q| (q.exec_date, q.seq))
        {
            q.exec_date = ref_d;
            queue.sort_by_key(|q| std::cmp::Reverse((q.exec_date, q.seq)));
            true
        } else {
            false
        }
    };
    let mut settled_origination_fee_rebate_cents = 0i64;
    let opening_stub_opt: Option<(Ymd, i64)> = opening_parsed
        .as_ref()
        .filter(|po| po.op.accrued_since_due_date_cents > 0)
        .map(|po| (po.as_of, po.op.accrued_since_due_date_cents));
    let opening_split_opt: Option<(Ymd, i64, Option<i64>)> = opening_parsed.as_ref().and_then(|po| {
        let sd_str = po.op.current_period_split_date.as_deref()?;
        let sd = Ymd::parse(sd_str)?;
        let pre = po.op.current_period_pre_split_interest_cents?;
        Some((sd, pre, po.op.current_period_stub_principal_cents))
    });
    let opening_prepaid_periods: std::cell::RefCell<Vec<(Ymd, Ymd, i64, i64)>> =
        std::cell::RefCell::new(opening_parsed
        .as_ref()
        .map(|po| {
            po.op
                .prepaid_future_periods
                .iter()
                .filter_map(|pp| {
                    let ps = Ymd::parse(&pp.period_start)?;
                    let dd = Ymd::parse(&pp.due_date)?;
                    Some((ps, dd, pp.opening_balance_cents, pp.paid_interest_cents))
                })
                .collect()
        })
        .unwrap_or_default());

    let mut total_refunded_cents = 0i64;
    let mut total_overpayment_cents = 0i64;
    let mut total_forgiven_cents = 0i64;
    let mut held_early_payments_cents = 0i64;
    let mut unused_interest_credit_cents = 0i64;
    let mut deposit_traces: Vec<DepositAllocationTrace> = Vec::with_capacity(indexed_deposits.len());
    let mut accrual_lines: Vec<AccrualStretchLine> = Vec::new();

    let default_waterfall: Vec<String> = if input.custom_waterfall.is_empty() {
        vec!["FEES".into(), "INTEREST".into(), "PRINCIPAL".into()]
    } else {
        input.custom_waterfall.clone()
    };

    let mut dsi_principal = initial_balance;
    let mut dsi_unpaid_interest = opening_unpaid_interest;
    let mut dsi_cursor = schedule_start;
    let mut dsi_bal_mod_idx = 0usize;
    let mut paid_off_date: Option<Ymd> = None;
    let mut amort_paid_off = false;
    let mut amort_settled_on: Option<Ymd> = None;
    let mut amort_closing_deposits: Vec<String> = Vec::new();
    let mut bill_reopen_due_floor: Vec<Option<Ymd>> = vec![None; bills.len()];
    if let Some(op) = &input.opening {
        for ub in &op.unpaid_bills {
            if let Some(ref since_s) = ub.past_due_since {
                if !since_s.trim().is_empty() {
                    let since = Ymd::parse(since_s).ok_or_else(|| {
                        format!("Invalid opening unpaidBill pastDueSince: {}", since_s)
                    })?;
                    if let Some(i) = bills.iter().position(|b| b.due_date == ub.due_date) {
                        bill_reopen_due_floor[i] = Some(since);
                    }
                }
            }
        }
    }
    let mut settled_on_any: Option<Ymd> = None;
    let mut reopened_on_any: Option<Ymd> = None;
    let mut amort_forgiven_prin = 0i64;
    let mut amort_int_credit_to_prin = 0i64;
    let mut amort_forgiven_int = 0i64;
    let mut amort_opening_int_remaining = opening_unpaid_interest;

    let mut mob_closing_last_assessed: Option<Ymd> = None;
    let mut mob_closing_billed_unpaid_interest: i64 = 0;
    let mut mob_closing_open_billed_prin: i64 = 0;
    let mut closing_at_end_int: i64 = 0;
    let mut closing_next_bill_int: i64 = 0;
    let mut closing_next_bill_paid_int: i64 = 0;
    let mut closing_at_end_int_for_snap: i64 = 0;
    let mut mob_closing_stub_interest: i64 = 0;
    let mut mob_closing_split: Option<(Ymd, i64, Option<i64>)> = None;
    let mut mob_closing_split_wps: Option<(Ymd, i64, Option<i64>)> = None;
    let amort_closing_split: Option<(Ymd, i64, Option<i64>)> = None;
    let amort_closing_stub_earned: Option<i64> = None;
    let mut closing_regular_pmt: i64 = active_regular_pmt;
    let mut dsi_closing_unpaid_interest: i64 = opening_unpaid_interest;
    let mut dsi_neg_int_adj_credits: i64 = 0;
    let mut dsi_pre_freq_skip_done: HashSet<(Ymd, Ymd)> = HashSet::new();
    let mut dsi_closing_carry: Option<DsiExactCarry> = None;
    let mut dsi_closing_stretch_origin: Option<(Ymd, i64, Option<DsiExactCarry>)> = None;
    let mut dsi_wbp_closing_state: Option<WithinBillingPeriodAccrual> = None;
    let mut amort_unapplied_int_credit_final: i64 = 0;
    let mut amort_fee_pushed_int_final: i64 = 0;
    let mut amort_io_overpaid_credit_final: i64 = 0;
    let mut amort_opening_prin_reclass: i64 = 0;
    let mut amort_prin_timeline_final: Vec<(Ymd, i64)> = Vec::new();
    let mut amort_post_near_payoff_final: Option<(Ymd, i64, i64)> = None;

    if let Some(cancel_d) = cancel_date_as_of {
        // Canceled loan (#40): reverse all interest, zero principal, return all applied cash as overpayment
        for (eff, _, dep) in &indexed_deposits {
            let returned_as_of = deposit_returned_as_of(dep, snapshot, as_known_on)?;
            let applied_now = dep.active && !returned_as_of && !dep.is_adhoc_refund && *eff <= snapshot;
            let mut refunded_as_of = 0i64;
            let mut active_refunds = Vec::new();
            for r in &dep.refunds {
                if !event_known_on(&r.entered_date, as_known_on)? {
                    continue;
                }
                if Ymd::parse(&r.effective_date).is_some_and(|d| d <= snapshot) {
                    refunded_as_of = checked_add_i64(refunded_as_of, r.amount_cents, "refundedCents")?;
                    active_refunds.push(r.clone());
                }
            }
            let net_cash = (dep.amount_cents - refunded_as_of).max(0);
            if applied_now {
                total_refunded_cents = checked_add_i64(total_refunded_cents, refunded_as_of, "totalRefundedCents")?;
                total_overpayment_cents = checked_add_i64(total_overpayment_cents, net_cash, "unallocatedOverpaymentCents")?;
            }
            deposit_traces.push(DepositAllocationTrace {
                deposit_id: dep.id.clone(),
                effective_date: eff.to_iso(),
                channel: dep.channel.clone(),
                note: dep.note.clone(),
                gross_amount_cents: dep.amount_cents,
                refunded_cents: refunded_as_of,
                net_applied_cents: 0,
                excess_to_principal_cents: 0,
                unallocated_excess_cents: if applied_now { net_cash } else { 0 },
                allocated_fees_cents: 0,
                allocated_interest_cents: 0,
                allocated_principal_cents: 0,
                loan_principal_before_cents: 0,
                loan_principal_after_cents: 0,
                bills_touched: Vec::new(),
                bill_allocations: Vec::new(),
                refunds: active_refunds,
                active: dep.active && !returned_as_of,
                applied_as_of_snapshot: applied_now,
                held_until_due_date: None,
            });
        }
        dsi_principal = 0;
        dsi_unpaid_interest = 0;
        paid_off_date = Some(cancel_d);
        amort_paid_off = true;
    } else if input.billing_model == BillingModel::DailySimpleInterest {
        let mut forgive_idx = 0usize;
        let mut int_adj_idx = 0usize;
        let mut cap_idx = 0usize;
        let mut sa_idx = 0usize;
        let mut dsi_at_end_deferred_int = opening_at_end_int;
        let mut dsi_at_end_released = false;
        if let Some(own) = opening_parsed.as_ref().and_then(|po| po.op.current_period_unpaid_interest_cents) {
            let open_month = |iv: &[(Ymd, Ymd)]| iv.iter().any(|&(a, b)| a <= schedule_start && schedule_start < b);
            if open_month(&at_end_skip_intervals.borrow()) {
                let own_clamped = own
                    .min(dsi_unpaid_interest.saturating_add(opening_next_bill_int))
                    .max(0);
                dsi_unpaid_interest -= own_clamped;
                dsi_at_end_deferred_int = checked_add_i64(dsi_at_end_deferred_int, own_clamped, "dsiOpeningAtEndInt")?;
            } else if open_month(&waived_skip_intervals.borrow()) {
                // #204 #4: Do not clamp waived open-period interest against negative interest credits.
                dsi_unpaid_interest = checked_sub_i64(dsi_unpaid_interest, own.max(0), "dsiOpeningWaivedInt")?;
            }
        }
        if opening_next_bill_int > 0 {
            dsi_unpaid_interest = checked_add_i64(
                dsi_unpaid_interest,
                opening_next_bill_int,
                "dsiOpeningNextBillInt",
            )?;
        }
        if opening_parsed.as_ref().is_some_and(|po| po.op.payments_left == 0) && dsi_at_end_deferred_int > 0 {
            dsi_unpaid_interest = checked_add_i64(
                dsi_unpaid_interest,
                dsi_at_end_deferred_int,
                "dsiOpeningAtEndInt",
            )?;
            dsi_at_end_deferred_int = 0;
            dsi_at_end_released = true;
        }
        let mut dsi_prin_timeline: Vec<(Ymd, i64)> = vec![(schedule_start, initial_balance)];
        let has_rate_change_on_start = rate_overrides_m.iter().any(|&(d, _)| d == schedule_start);
        let mut dsi_wbp_state = if input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod {
            opening_exact_carry
                .filter(|_| !has_rate_change_on_start)
                .map(WithinBillingPeriodAccrual::from_carry)
                .unwrap_or_else(WithinBillingPeriodAccrual::new)
        } else {
            WithinBillingPeriodAccrual::new()
        };
        let mut dsi_stretch_carry: Option<DsiExactCarry> = if matches!(
            input.interest_rounding_rule,
            DsiInterestRoundingRule::PerPayment | DsiInterestRoundingRule::KeepFraction
        ) && !has_rate_change_on_start
        {
            opening_exact_carry
        } else {
            None
        };
        // Issue #97 & #119: Refresh DSI interest-only bills using hoisted `refresh_io_bills` (which moves overpaid cash forward).
        let refresh_dsi_io_bills = |prin_tl: &[(Ymd, i64)],
                                    b_list: &mut [ServicingBill],
                                    bd_list: &[(Ymd, Ymd)],
                                    io_flags: &[bool],
                                    pa_list: &[u8]|
         -> Result<(), String> {
            let _ = refresh_io_bills(
                prin_tl,
                None,
                false,
                b_list,
                bd_list,
                &mut [],
                &mut [],
                &mut [],
                io_flags,
                pa_list,
            )?;
            Ok(())
        };
        let apply_int_adjs_up_to = |up_to: Ymd,
                                    a_idx: &mut usize,
                                    prin: &mut i64,
                                    unpaid_int: &mut i64|
         -> Result<(), String> {
            while *a_idx < parsed_int_adjs.len() && parsed_int_adjs[*a_idx].0 <= up_to {
                let (_, _, adj) = parsed_int_adjs[*a_idx];
                *a_idx += 1;
                *unpaid_int = checked_add_i64(*unpaid_int, adj.amount_cents, "dsiInterestAdjCents")?;
                if input.interest_adjustment_credit_to_principal && *unpaid_int < 0 {
                    let spill = (-*unpaid_int).min(*prin);
                    *prin -= spill;
                    *unpaid_int += spill;
                }
            }
            Ok(())
        };

        // Helper for DSI accrual honoring waived SKIP intervals, AT_END SKIP intervals (#51),
        // anchor transitions (#53, #71, #72), WITHIN_BILLING_PERIOD (#62), and exact handoff carry (#76).
        let accrue_dsi_segment = |prin: i64,
                                  from: Ymd,
                                  to: Ymd,
                                  unpaid_int: &mut i64,
                                  at_end_int: &mut i64,
                                  wbp: &mut WithinBillingPeriodAccrual,
                                  stretch_carry: &mut Option<DsiExactCarry>,
                                  cur_bill_dates: &[(Ymd, Ymd)],
                                  lines: &mut Vec<AccrualStretchLine>,
                                  note: &str|
         -> Result<(), String> {
            if prin <= 0 || to <= from {
                return Ok(());
            }
            let due_dates_now: Vec<Ymd> = cur_bill_dates.iter().map(|&(_, d)| d).collect();
            let waived_skip_intervals = waived_skip_intervals.borrow();
            let at_end_skip_intervals = at_end_skip_intervals.borrow();
            if waived_skip_intervals.is_empty() && at_end_skip_intervals.is_empty() {
                if input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod {
                    let (acc, _) = accrue_within_billing_period(
                        prin,
                        from,
                        to,
                        effective_base_rate_m,
                        &rate_overrides_m,
                        input.convention,
                        input.rounding_mode,
                        effective_first_anchor,
                        &anchor_schedule.borrow(),
                        ppy_u32,
                        &due_dates_now,
                        wbp,
                        Some(lines),
                        Some(note),
                    )?;
                    *unpaid_int = checked_add_i64(*unpaid_int, acc, "dsiUnpaidInterestCents")?;
                } else {
                    let (acc, _, next_carry) = accrue_across_rates_and_anchors_with_carry(
                        prin,
                        from,
                        to,
                        effective_base_rate_m,
                        &rate_overrides_m,
                        input.convention,
                        input.rounding_mode,
                        effective_anchor_opt,
                        &anchor_schedule.borrow(),
                        ppy_u32,
                        stretch_carry.take(),
                        Some(lines),
                        Some(note),
                    )?;
                    *stretch_carry = if input.interest_rounding_rule == DsiInterestRoundingRule::KeepFraction {
                        next_carry.map(DsiExactCarry::keep_fraction_only)
                    } else {
                        next_carry
                    };
                    *unpaid_int = checked_add_i64(*unpaid_int, acc, "dsiUnpaidInterestCents")?;
                }
                return Ok(());
            }
            let mut cuts: Vec<Ymd> = vec![to];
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
                let in_waived = waived_skip_intervals.iter().any(|&(a, b)| cur >= a && seg_end <= b);
                if in_waived {
                    *stretch_carry = None;
                    cur = seg_end;
                    continue;
                }
                let at_end_iv = at_end_skip_intervals
                    .iter()
                    .find(|&&(a, b)| cur >= a && seg_end <= b)
                    .copied();
                let in_at_end = at_end_iv.is_some();
                let (acc, _) = if !in_at_end
                    && input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod
                {
                    accrue_within_billing_period(
                        prin,
                        cur,
                        seg_end,
                        effective_base_rate_m,
                        &rate_overrides_m,
                        input.convention,
                        input.rounding_mode,
                        effective_first_anchor,
                        &anchor_schedule.borrow(),
                        ppy_u32,
                        &due_dates_now,
                        wbp,
                        Some(lines),
                        Some(note),
                    )?
                } else {
                    let (a, er, nc) = accrue_across_rates_and_anchors_with_carry(
                        prin,
                        cur,
                        seg_end,
                        effective_base_rate_m,
                        &rate_overrides_m,
                        input.convention,
                        input.rounding_mode,
                        effective_anchor_opt,
                        &anchor_schedule.borrow(),
                        ppy_u32,
                        if at_end_iv.is_some_and(|(a, _)| cur == a) {
                            None
                        } else {
                            stretch_carry.take()
                        },
                        Some(lines),
                        Some(if in_at_end { "DSI skipped period interest (AT_END)" } else { note }),
                    )?;
                    // Inside an `AT_END` period the exact fraction runs on until the skipped due date (#123).
                    *stretch_carry = if at_end_iv.is_some_and(|(_, b)| seg_end == b) {
                        None
                    } else {
                        nc
                    };
                    (a, er)
                };
                if in_at_end {
                    *at_end_int = checked_add_i64(*at_end_int, acc, "dsiAtEndDeferredInt")?;
                } else {
                    *unpaid_int = checked_add_i64(*unpaid_int, acc, "dsiUnpaidInterestCents")?;
                }
                cur = seg_end;
            }
            Ok(())
        };

        let bal_mod_reopens_dsi: std::cell::RefCell<Vec<(Ymd, i64)>> = std::cell::RefCell::new(Vec::new());
        let advance_dsi_to = |target: Ymd,
                              prin: &mut i64,
                              unpaid_int: &mut i64,
                              at_end_int: &mut i64,
                              at_end_rel: &mut bool,
                              cursor: &mut Ymd,
                              m_idx: &mut usize,
                              wbp: &mut WithinBillingPeriodAccrual,
                              stretch_carry: &mut Option<DsiExactCarry>,
                              cur_bill_dates: &[(Ymd, Ymd)],
                              prin_tl: &mut Vec<(Ymd, i64)>,
                              lines: &mut Vec<AccrualStretchLine>|
         -> Result<(), String> {
            while *m_idx < bal_mods_as_of_snapshot.len() && bal_mods_as_of_snapshot[*m_idx].0 <= target {
                let (md, amt) = bal_mods_as_of_snapshot[*m_idx];
                *m_idx += 1;
                if md > *cursor {
                    accrue_dsi_segment(
                        *prin,
                        *cursor,
                        md,
                        unpaid_int,
                        at_end_int,
                        wbp,
                        stretch_carry,
                        cur_bill_dates,
                        lines,
                        "DSI accrual before balance modification",
                    )?;
                    *cursor = md;
                }
                let before_mod_was_zero = *prin == 0;
                *prin = checked_add_i64(*prin, amt, "dsiPrincipalCents")?.max(0);
                *stretch_carry = None;
                prin_tl.push((md, *prin));
                if *prin > MAX_MONETARY_CENTS {
                    return Err(format!("DSI principal exceeds {}", MAX_MONETARY_CENTS));
                }
                if amt > 0 && *prin > 0 && before_mod_was_zero {
                    bal_mod_reopens_dsi.borrow_mut().push((md, amt));
                }
            }
            if target > *cursor {
                accrue_dsi_segment(
                    *prin,
                    *cursor,
                    target,
                    unpaid_int,
                    at_end_int,
                    wbp,
                    stretch_carry,
                    cur_bill_dates,
                    lines,
                    "DSI accrual",
                )?;
                *cursor = target;
            }
            if *at_end_int > 0 && last_due_cell.get().is_some_and(|last| target >= last) {
                *unpaid_int = checked_add_i64(*unpaid_int, *at_end_int, "dsiUnpaidInterestCents")?;
                *at_end_int = 0;
                *at_end_rel = true;
            }
            Ok(())
        };

        let apply_forgiveness_up_to = |cutoff: Ymd,
                                       skip_rem_on_cutoff: bool,
                                       f_idx: &mut usize,
                                       a_idx: &mut usize,
                                       prin: &mut i64,
                                       unpaid_int: &mut i64,
                                       at_end_int: &mut i64,
                                       at_end_rel: &mut bool,
                                       cursor: &mut Ymd,
                                       m_idx: &mut usize,
                                       wbp: &mut WithinBillingPeriodAccrual,
                                       stretch_carry: &mut Option<DsiExactCarry>,
                                       cur_bill_dates: &[(Ymd, Ymd)],
                                       total_forg: &mut i64,
                                       closed: &mut Option<Ymd>,
                                       df_list: &mut [DatedFeeState],
                                       b_list: &mut [ServicingBill],
                                       prin_tl: &mut Vec<(Ymd, i64)>,
                                       sa_cents: &mut i64,
                                       lines: &mut Vec<AccrualStretchLine>|
         -> Result<(), String> {
            while *f_idx < forgive_events.len()
                && (forgive_events[*f_idx].0 < cutoff
                    || (forgive_events[*f_idx].0 == cutoff
                        && (!skip_rem_on_cutoff || !forgive_events[*f_idx].5)))
            {
                let (fd, _, fp, fi, ff, f_rem) = forgive_events[*f_idx];
                *f_idx += 1;
                // Issue #50: Accrue interest up to `fd` whenever principal changes (fp > 0 or charge-off f_rem);
                // for pure interest/fee forgiveness, subtract directly without splitting the accrual interval!
                if (f_rem || fp > 0) && fd >= *cursor {
                    advance_dsi_to(
                        fd,
                        prin,
                        unpaid_int,
                        at_end_int,
                        at_end_rel,
                        cursor,
                        m_idx,
                        wbp,
                        stretch_carry,
                        cur_bill_dates,
                        prin_tl,
                        lines,
                    )?;
                }
                apply_int_adjs_up_to(fd, a_idx, prin, unpaid_int)?;
                if f_rem {
                    let rem_fees = waive_all_open_fees(df_list, b_list, fd)?;
                    let forg_int = checked_add_i64((*unpaid_int).max(0), *at_end_int, "totalForgivenCents")?;
                    let forg_now = checked_add_i64(
                        checked_add_i64(
                            checked_add_i64(*prin, *sa_cents, "totalForgivenCents")?,
                            forg_int,
                            "totalForgivenCents",
                        )?,
                        rem_fees,
                        "totalForgivenCents",
                    )?;
                    *total_forg = checked_add_i64(*total_forg, forg_now, "totalForgivenCents")?;
                    *prin = 0;
                    *sa_cents = 0;
                    *unpaid_int = 0;
                    *at_end_int = 0;
                    *stretch_carry = None;
                    prin_tl.push((fd, 0));
                    if closed.is_none() {
                        *closed = Some(fd);
                    }
                } else {
                    let df_p = fp.min(*prin);
                    *prin -= df_p;
                    if df_p > 0 {
                        *stretch_carry = None;
                        prin_tl.push((fd, *prin));
                    }
                    // Issue #50: full forgiven interest carries forward as interest credit if larger than current accrued
                    let df_i = fi;
                    *unpaid_int = checked_sub_i64(*unpaid_int, df_i, "dsiForgivenInterest")?;
                    io_take_off(fd, df_i, true, b_list, cur_bill_dates);
                    let actual_ff = consume_dated_fees_up_to(df_list, fd, ff);
                    *total_forg = checked_add_i64(*total_forg, df_p + df_i + actual_ff, "totalForgivenCents")?;
                }
            }
            Ok(())
        };

        // Chronological ADD_TO_PRINCIPAL & SET_ASIDE helper for DSI (#96)
        let apply_dsi_cap_and_set_aside_up_to = |cutoff: Ymd,
                                                 strict_before: bool,
                                                 c_idx: &mut usize,
                                                 s_idx: &mut usize,
                                                 a_idx: &mut usize,
                                                 prin: &mut i64,
                                                 unpaid_int: &mut i64,
                                                 at_end_int: &mut i64,
                                                 at_end_rel: &mut bool,
                                                 sa_cents: &mut i64,
                                                 tot_cap_prin: &mut i64,
                                                 tot_sa_prin: &mut i64,
                                                 tot_sa_int: &mut i64,
                                                 cursor: &mut Ymd,
                                                 m_idx: &mut usize,
                                                 wbp: &mut WithinBillingPeriodAccrual,
                                                 stretch_carry: &mut Option<DsiExactCarry>,
                                                 cur_bill_dates: &[(Ymd, Ymd)],
                                                 b_list: &mut [ServicingBill],
                                                 prin_tl: &mut Vec<(Ymd, i64)>,
                                                 df_list: &mut [DatedFeeState],
                                                 lines: &mut Vec<AccrualStretchLine>|
         -> Result<(), String> {
            loop {
                let next_c = if *c_idx < add_to_principal_events.len()
                    && (if strict_before {
                        add_to_principal_events[*c_idx].eff < cutoff
                    } else {
                        add_to_principal_events[*c_idx].eff <= cutoff
                    })
                {
                    Some(add_to_principal_events[*c_idx].eff)
                } else {
                    None
                };
                let next_s = if *s_idx < set_aside_events.len()
                    && (if strict_before {
                        set_aside_events[*s_idx].eff < cutoff
                    } else {
                        set_aside_events[*s_idx].eff <= cutoff
                    })
                {
                    Some(set_aside_events[*s_idx].eff)
                } else {
                    None
                };
                match (next_c, next_s) {
                    (None, None) => break,
                    (Some(cd), s_opt) if s_opt.is_none_or(|sd| cd <= sd) => {
                        let ev = add_to_principal_events[*c_idx].clone();
                        *c_idx += 1;
                        if cd >= *cursor {
                            advance_dsi_to(
                                cd, prin, unpaid_int, at_end_int, at_end_rel, cursor, m_idx, wbp,
                                stretch_carry, cur_bill_dates, prin_tl, lines,
                            )?;
                        }
                        apply_int_adjs_up_to(cd, a_idx, prin, unpaid_int)?;
                        let mut added_p = 0i64;
                        if let Some(amt) = ev.interest {
                            let avail = (*unpaid_int).max(0);
                            let cap_i = match amt {
                                AddToPrincipalAmount::All => avail,
                                AddToPrincipalAmount::Cents(c) => c.min(avail),
                            };
                            if cap_i > 0 {
                                *unpaid_int -= cap_i;
                                added_p = checked_add_i64(added_p, cap_i, "dsiCapInterest")?;
                                // Issue #114: Lower past-due bills' remaining interest FIFO so the same dollars
                                // are never both past due and capitalized into principal (matches AMORTIZED).
                                let taken_cap = reduce_past_due_bill_interest_fifo(
                                    b_list,
                                    cur_bill_dates,
                                    cd,
                                    cap_i,
                                    true,
                                    None,
                                    &mut io_taken_off.borrow_mut(),
                                );
                                io_take_off(cd, cap_i - taken_cap, false, b_list, cur_bill_dates);
                            }
                        }
                        if let Some(f_amt) = ev.fees {
                            let max_f = match f_amt {
                                AddToPrincipalAmount::All => i64::MAX,
                                AddToPrincipalAmount::Cents(c) => c,
                            };
                            let take_f = consume_dated_fees_up_to(df_list, cd, max_f);
                            added_p = checked_add_i64(added_p, take_f, "dsiCapFees")?;
                        }
                        if added_p > 0 {
                            *prin = checked_add_i64(*prin, added_p, "dsiPrincipalCents")?;
                            *tot_cap_prin = checked_add_i64(*tot_cap_prin, added_p, "totalCapitalizedPrincipal")?;
                            *stretch_carry = None;
                            prin_tl.push((cd, *prin));
                            principal_moves.borrow_mut().push((cd, added_p));
                        }
                    }
                    (_, Some(sd)) => {
                        let ev = set_aside_events[*s_idx].clone();
                        *s_idx += 1;
                        if sd >= *cursor {
                            advance_dsi_to(
                                sd, prin, unpaid_int, at_end_int, at_end_rel, cursor, m_idx, wbp,
                                stretch_carry, cur_bill_dates, prin_tl, lines,
                            )?;
                        }
                        apply_int_adjs_up_to(sd, a_idx, prin, unpaid_int)?;
                        let sa_p = ev.principal_cents.min(*prin);
                        if sa_p > 0 {
                            *prin -= sa_p;
                            *sa_cents = checked_add_i64(*sa_cents, sa_p, "setAsideCents")?;
                            *tot_sa_prin = checked_add_i64(*tot_sa_prin, sa_p, "totalSetAsideFromPrin")?;
                            *stretch_carry = None;
                            prin_tl.push((sd, *prin));
                            principal_moves.borrow_mut().push((sd, -sa_p));
                        }
                        let sa_i = ev.interest_cents.min((*unpaid_int).max(0));
                        if sa_i > 0 {
                            *unpaid_int -= sa_i;
                            *sa_cents = checked_add_i64(*sa_cents, sa_i, "setAsideCents")?;
                            *tot_sa_int = checked_add_i64(*tot_sa_int, sa_i, "totalSetAsideFromInt")?;
                            // #132 Choice 2 & #131: Lower missed bills' unpaid interest FIFO (all bill types) and track IO remainder.
                            let taken_sa = reduce_past_due_bill_interest_fifo(
                                b_list,
                                cur_bill_dates,
                                sd,
                                sa_i,
                                true,
                                Some((onboarding_unpaid_count, io_end.get())),
                                &mut io_taken_off.borrow_mut(),
                            );
                            io_take_off(sd, sa_i - taken_sa, false, b_list, cur_bill_dates);
                        }
                    }
                    (Some(_), None) => unreachable!(),
                }
            }
            Ok(())
        };

        // Collect all distinct DSI lifecycle dates so same-day events run in strict phase order (#96, #98, #99)
        let dsi_lifecycle_dates = collect_lifecycle_dates(
            snapshot,
            forgive_events.iter().map(|&(d, ..)| d),
            &parsed_int_adjs,
            !forgive_events.is_empty(),
            false,
            &dated_fees,
            add_to_principal_events
                .iter()
                .map(|e| e.eff)
                .chain(set_aside_events.iter().map(|e| e.eff))
                .chain(re_age_events.iter().map(|&(d, ..)| d))
                .chain(live_recalc_batches.iter().filter(|b| b.ev_date <= snapshot).map(|b| b.ev_date))
                .chain(modify_events.iter().map(|e| e.eff))
                .chain(frequency_events.iter().map(|e| e.eff)),
        );
        let mut dsi_lc_idx = 0usize;
        let mut dsi_rf_lc_idx = 0usize;

        // #157: Non-mutating credit-closure check for DSI. Closes on `cd` when a negative
        // interestAdjustment or FORGIVE { interestCents } brings principal + setAside + accruedInterest <= 0
        // and no unpaid fees remain on `cd`. Never mutates accrual state if the loan stays open.
        #[allow(clippy::too_many_arguments)]
        let try_close_dsi_by_credit_on = |cd: Ymd,
                                          prin: &mut i64,
                                          unpaid_int: &mut i64,
                                          at_end_int: &mut i64,
                                          at_end_rel: &mut bool,
                                          cursor: &mut Ymd,
                                          m_idx: &mut usize,
                                          a_idx: &mut usize,
                                          wbp: &mut WithinBillingPeriodAccrual,
                                          stretch_carry: &mut Option<DsiExactCarry>,
                                          sa_cents: &mut i64,
                                          unused_cr: &mut i64,
                                          po_date: &mut Option<Ymd>,
                                          prin_tl: &mut Vec<(Ymd, i64)>,
                                          b_list: &mut [ServicingBill],
                                          bd_list: &[(Ymd, Ymd)],
                                          df_list: &[DatedFeeState],
                                          lines: &mut Vec<AccrualStretchLine>,
                                          warn_list: &mut Vec<ServicingWarning>|
         -> Result<bool, String> {
            if po_date.is_some() {
                return Ok(false);
            }
            let has_neg_adj_le = parsed_int_adjs[*a_idx..]
                .iter()
                .any(|&(d, _, adj)| d <= cd && adj.amount_cents < 0);
            if !has_neg_adj_le && *unpaid_int >= 0 {
                return Ok(false);
            }
            if sum_unpaid_fees_at(cd, b_list, bd_list, df_list)? > 0 {
                return Ok(false);
            }
            let mut p_tmp = *prin;
            let mut ui_tmp = *unpaid_int;
            let mut ae_tmp = *at_end_int;
            let mut aer_tmp = *at_end_rel;
            let mut cur_tmp = *cursor;
            let mut bm_tmp = *m_idx;
            let mut wbp_tmp = wbp.clone();
            let mut sc_tmp = *stretch_carry;
            let mut ia_tmp = *a_idx;
            let mut ptl_tmp = Vec::new();
            let mut lines_tmp = Vec::new();
            if cd >= cur_tmp {
                advance_dsi_to(
                    cd, &mut p_tmp, &mut ui_tmp, &mut ae_tmp, &mut aer_tmp, &mut cur_tmp,
                    &mut bm_tmp, &mut wbp_tmp, &mut sc_tmp, bd_list, &mut ptl_tmp, &mut lines_tmp,
                )?;
            }
            apply_int_adjs_up_to(cd, &mut ia_tmp, &mut p_tmp, &mut ui_tmp)?;
            let net_total_tmp = (p_tmp as i128) + (*sa_cents as i128) + (ui_tmp as i128) + (ae_tmp as i128);
            if net_total_tmp > 0 {
                return Ok(false);
            }
            if cd >= *cursor {
                advance_dsi_to(
                    cd, prin, unpaid_int, at_end_int, at_end_rel, cursor, m_idx, wbp,
                    stretch_carry, bd_list, prin_tl, lines,
                )?;
            }
            apply_int_adjs_up_to(cd, a_idx, prin, unpaid_int)?;
            let prin_and_sa = checked_add_i64(*prin, *sa_cents, "dsiCreditClosePrinSa")?;
            let net_int = checked_add_i64(*unpaid_int, *at_end_int, "dsiCreditCloseNetInt")?;
            let raw_cr = (-net_int).max(0);
            let applied_cr = raw_cr.min(prin_and_sa);
            emit_credit_exceeds_balance_warning(warn_list, None, cd, raw_cr, prin_and_sa, applied_cr);
            if applied_cr > 0 {
                *unused_cr = checked_add_i64(*unused_cr, applied_cr, "unusedInterestCreditCents")?;
            }
            *prin = 0;
            *sa_cents = 0;
            *unpaid_int = 0;
            *at_end_int = 0;
            *stretch_carry = None;
            prin_tl.push((cd, 0));
            *po_date = Some(cd);
            drop_bill_fees_after_payoff(b_list, bd_list, cd, input.fees_count_toward_delinquency);
            mark_due_bills_paid_through(b_list, bd_list, cd);
            Ok(true)
        };

        // #161 Q1: When `interestAdjustmentCreditToPrincipal: true`, commit a negative interestAdjustment
        // on its effectiveDate `d` whenever it spills onto principal (even if the loan stays open or has unpaid fees),
        // so subsequent DSI accrual runs on the lowered principal and handoff continuity holds.
        #[allow(clippy::too_many_arguments)]
        let apply_dsi_principal_spilling_int_adjs_on = |d: Ymd,
                                                        prin: &mut i64,
                                                        unpaid_int: &mut i64,
                                                        at_end_int: &mut i64,
                                                        at_end_rel: &mut bool,
                                                        cursor: &mut Ymd,
                                                        m_idx: &mut usize,
                                                        a_idx: &mut usize,
                                                        wbp: &mut WithinBillingPeriodAccrual,
                                                        stretch_carry: &mut Option<DsiExactCarry>,
                                                        po_date: &Option<Ymd>,
                                                        prin_tl: &mut Vec<(Ymd, i64)>,
                                                        bd_list: &[(Ymd, Ymd)],
                                                        lines: &mut Vec<AccrualStretchLine>|
         -> Result<(), String> {
            if !input.interest_adjustment_credit_to_principal || po_date.is_some() {
                return Ok(());
            }
            let has_neg_adj_le = parsed_int_adjs[*a_idx..]
                .iter()
                .any(|&(ad, _, adj)| ad <= d && adj.amount_cents < 0);
            if !has_neg_adj_le {
                return Ok(());
            }
            let mut p_tmp = *prin;
            let mut ui_tmp = *unpaid_int;
            let mut ae_tmp = *at_end_int;
            let mut aer_tmp = *at_end_rel;
            let mut cur_tmp = *cursor;
            let mut bm_tmp = *m_idx;
            let mut wbp_tmp = wbp.clone();
            let mut sc_tmp = *stretch_carry;
            let mut ia_tmp = *a_idx;
            let mut ptl_tmp = Vec::new();
            let mut lines_tmp = Vec::new();
            if d >= cur_tmp {
                advance_dsi_to(
                    d, &mut p_tmp, &mut ui_tmp, &mut ae_tmp, &mut aer_tmp, &mut cur_tmp,
                    &mut bm_tmp, &mut wbp_tmp, &mut sc_tmp, bd_list, &mut ptl_tmp, &mut lines_tmp,
                )?;
            }
            let before_probe_p = p_tmp;
            apply_int_adjs_up_to(d, &mut ia_tmp, &mut p_tmp, &mut ui_tmp)?;
            if p_tmp >= before_probe_p {
                return Ok(());
            }
            if d >= *cursor {
                advance_dsi_to(
                    d, prin, unpaid_int, at_end_int, at_end_rel, cursor, m_idx, wbp,
                    stretch_carry, bd_list, prin_tl, lines,
                )?;
            }
            let before_p = *prin;
            apply_int_adjs_up_to(d, a_idx, prin, unpaid_int)?;
            let spill = before_p - *prin;
            if spill > 0 {
                *stretch_carry = None;
                prin_tl.push((d, *prin));
                principal_moves.borrow_mut().push((d, -spill));
            }
            Ok(())
        };

        // Single-source-of-truth DSI lifecycle day step (shared by pre- and post-deposit loops).
        macro_rules! run_dsi_lifecycle_day {
            ($d:expr) => {{
                let d: Ymd = $d;
                apply_forgiveness_up_to(
                    d, false, &mut forgive_idx, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                    &mut dsi_at_end_deferred_int, &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                    &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut total_forgiven_cents,
                    &mut paid_off_date, &mut dated_fees, &mut bills, &mut dsi_prin_timeline, &mut set_aside_cents,
                    &mut accrual_lines,
                )?;
                apply_dsi_cap_and_set_aside_up_to(
                    d, false, &mut cap_idx, &mut sa_idx, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                    &mut dsi_at_end_deferred_int, &mut dsi_at_end_released, &mut set_aside_cents,
                    &mut total_capitalized_principal_cents, &mut total_set_aside_from_principal_cents,
                    &mut total_set_aside_from_interest_cents, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                    &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut bills, &mut dsi_prin_timeline,
                    &mut dated_fees, &mut accrual_lines,
                )?;
                apply_re_age_up_to(
                    d, &mut re_age_idx, &mut bills, &mut bill_dates, &mut deferred_carried_after,
                    &mut next_bill_carried_after, &mut at_end_carried_after,
                    &mut period_anchor_days, &mut is_io_bill, &mut warnings, post_last_bill_anchor, active_sm_pair,
                )?;
                let lr_ctx = if live_recalc_idx < live_recalc_batches.len()
                    && live_recalc_batches[live_recalc_idx].ev_date <= d
                {
                    let mut p_tmp = dsi_principal;
                    let mut ui_tmp = dsi_unpaid_interest;
                    let mut ae_tmp = dsi_at_end_deferred_int;
                    let mut aer_tmp = dsi_at_end_released;
                    let mut cur_tmp = dsi_cursor;
                    let mut bm_tmp = dsi_bal_mod_idx;
                    let mut wbp_tmp = dsi_wbp_state.clone();
                    let mut carry_tmp = dsi_stretch_carry;
                    let mut ptl_tmp = Vec::new();
                    let mut lines_tmp = Vec::new();
                    if d >= cur_tmp {
                        advance_dsi_to(
                            d, &mut p_tmp, &mut ui_tmp, &mut ae_tmp, &mut aer_tmp, &mut cur_tmp,
                            &mut bm_tmp, &mut wbp_tmp, &mut carry_tmp, &bill_dates, &mut ptl_tmp,
                            &mut lines_tmp,
                        )?;
                    }
                    let mut ia_tmp = int_adj_idx;
                    apply_int_adjs_up_to(d, &mut ia_tmp, &mut p_tmp, &mut ui_tmp)?;
                    let use_pre = bm_tmp == dsi_bal_mod_idx && ia_tmp == int_adj_idx;
                    if use_pre {
                        LiveRecalcContext {
                            real_principal: dsi_principal,
                            interest_to: Some((dsi_cursor, dsi_unpaid_interest, dsi_at_end_deferred_int)),
                            bal_mods_applied: dsi_bal_mod_idx,
                            cur_set_aside: set_aside_cents,
                            future_unpaid_dated_fees: 0,
                            future_opening_int: 0,
                            future_int_credit: 0,
                            dsi_carry: dsi_stretch_carry,
                        }
                    } else {
                        LiveRecalcContext {
                            real_principal: p_tmp,
                            interest_to: Some((cur_tmp, ui_tmp, ae_tmp)),
                            bal_mods_applied: bm_tmp,
                            cur_set_aside: set_aside_cents,
                            future_unpaid_dated_fees: 0,
                            future_opening_int: 0,
                            future_int_credit: 0,
                            dsi_carry: carry_tmp,
                        }
                    }
                } else {
                    LiveRecalcContext {
                        real_principal: dsi_principal,
                        interest_to: Some((dsi_cursor, dsi_unpaid_interest, dsi_at_end_deferred_int)),
                        bal_mods_applied: dsi_bal_mod_idx,
                        cur_set_aside: set_aside_cents,
                        future_unpaid_dated_fees: 0,
                        future_opening_int: 0,
                        future_int_credit: 0,
                        dsi_carry: dsi_stretch_carry,
                    }
                };
                apply_live_recalc_up_to(
                    d, false, &mut live_recalc_idx, &mut live_recalc_occurred, &mut active_regular_pmt,
                    lr_ctx, &mut bills, &bill_dates, &mut deferred_carried_after,
                    &mut next_bill_carried_after, &mut at_end_carried_after,
                    &period_anchor_days, &is_io_bill,
                )?;
                if modify_idx < modify_events.len() && modify_events[modify_idx].eff <= d {
                    if d >= dsi_cursor {
                        advance_dsi_to(
                            d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                            &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                            &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut dsi_prin_timeline,
                            &mut accrual_lines,
                        )?;
                    }
                    apply_int_adjs_up_to(d, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest)?;
                    if let Some(agreed) = modify_events.get(modify_idx).map(|e| e.eff).filter(|&e| e <= d) {
                        let (_, moved_p, _) = release_payments_on_replaced_bills(
                            agreed,
                            dsi_principal,
                            None,
                            None,
                            &bills,
                            &bill_dates,
                            &mut deposit_traces,
                            &mut bill_gap_credits.borrow_mut(),
                        )?;
                        dsi_principal = (dsi_principal - moved_p).max(0);
                    }
                    if apply_modify_up_to(
                        d, false, &mut modify_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                        Some(&mut dsi_at_end_deferred_int), None,
                        &mut set_aside_cents, &mut total_forgiven_cents, &mut total_capitalized_principal_cents,
                        &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents,
                        &mut active_regular_pmt, &mut bills, &mut bill_dates, &mut deferred_carried_after,
                        &mut next_bill_carried_after, &mut at_end_carried_after,
                        &mut period_anchor_days, &mut is_io_bill, &mut modifications_records,
                        &mut post_last_bill_anchor, &mut active_sm_pair,
                    )? {
                        sm_pair_cell.set(active_sm_pair);
                        dsi_stretch_carry = None;
                        dsi_prin_timeline.push((d, dsi_principal));
                    }
                }
                if frequency_idx < frequency_events.len() && frequency_events[frequency_idx].eff <= d {
                    if d >= dsi_cursor {
                        advance_dsi_to(
                            d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                            &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                            &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut dsi_prin_timeline,
                            &mut accrual_lines,
                        )?;
                    }
                    apply_int_adjs_up_to(d, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest)?;
                    if let Some(agreed) = frequency_events.get(frequency_idx).map(|e| e.eff).filter(|&e| e <= d) {
                        let (_, moved_p, _) = release_payments_on_replaced_bills(
                            agreed,
                            dsi_principal,
                            None,
                            None,
                            &bills,
                            &bill_dates,
                            &mut deposit_traces,
                            &mut bill_gap_credits.borrow_mut(),
                        )?;
                        if moved_p > 0 {
                            dsi_principal = (dsi_principal - moved_p).max(0);
                            dsi_prin_timeline.push((agreed, dsi_principal));
                        }
                    }
                    if apply_frequency_up_to(
                        d, false, &mut frequency_idx, dsi_principal, &mut dsi_unpaid_interest, Some(&mut dsi_at_end_deferred_int), set_aside_cents,
                        Some(dsi_cursor),
                        &mut active_regular_pmt, &mut bills, &mut bill_dates, &mut deferred_carried_after,
                        &mut next_bill_carried_after, &mut at_end_carried_after,
                        &mut period_anchor_days, &mut is_io_bill,
                        &mut post_last_bill_anchor, &mut active_sm_pair,
                    )? {
                        sm_pair_cell.set(active_sm_pair);
                        dsi_stretch_carry = None;
                        // #203: When a subsequent WAIVED/AT_END skip covers the first bill of a DSI FREQUENCY change,
                        // move/waive the pre-agreement portion `[a, d)` already accrued in `dsi_unpaid_interest`.
                        let pre_skip_own = |a: Ymd, to_d: Ymd, lines: &[AccrualStretchLine]| -> i64 {
                            lines
                                .iter()
                                .filter_map(|l| {
                                    let lf = Ymd::parse(&l.from_date)?;
                                    let lt = Ymd::parse(&l.to_date)?;
                                    if lt <= a || lf >= to_d {
                                        return None;
                                    }
                                    if lf >= a && lt <= to_d {
                                        return Some(l.interest_cents);
                                    }
                                    let s = lf.max(a);
                                    let e = lt.min(to_d);
                                    accrue_across_rates_and_anchors(
                                        l.principal_cents,
                                        s,
                                        e,
                                        effective_base_rate_m,
                                        &rate_overrides_m,
                                        input.convention,
                                        input.rounding_mode,
                                        effective_anchor_opt,
                                        &anchor_schedule.borrow(),
                                        ppy_u32,
                                        None,
                                        None,
                                    )
                                    .ok()
                                    .map(|(v, _)| v.min(l.interest_cents))
                                })
                                .fold(0i64, i64::saturating_add)
                        };
                        for iv in waived_skip_intervals.borrow().iter().copied() {
                            if iv.0 < d && iv.1 > d && dsi_pre_freq_skip_done.insert(iv) {
                                let neg_cr: i64 = parsed_int_adjs[..int_adj_idx]
                                    .iter()
                                    .filter(|&&(_, _, a)| a.amount_cents < 0)
                                    .map(|&(_, _, a)| -a.amount_cents)
                                    .fold(0i64, i64::saturating_add);
                                let own = pre_skip_own(iv.0, d, &accrual_lines)
                                    .min(dsi_unpaid_interest.saturating_add(neg_cr).max(0));
                                dsi_unpaid_interest = checked_sub_i64(dsi_unpaid_interest, own, "dsiFreqWaivedPreInt")?;
                            }
                        }
                        for iv in at_end_skip_intervals.borrow().iter().copied() {
                            if iv.0 < d && iv.1 > d && dsi_pre_freq_skip_done.insert(iv) {
                                let own = pre_skip_own(iv.0, d, &accrual_lines).min(dsi_unpaid_interest.max(0));
                                dsi_unpaid_interest -= own;
                                dsi_at_end_deferred_int = checked_add_i64(dsi_at_end_deferred_int, own, "dsiFreqAtEndPreInt")?;
                            }
                        }
                    }
                }
                let closed_by_cr = try_close_dsi_by_credit_on(
                    d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                    &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx, &mut int_adj_idx,
                    &mut dsi_wbp_state, &mut dsi_stretch_carry, &mut set_aside_cents,
                    &mut unused_interest_credit_cents, &mut paid_off_date, &mut dsi_prin_timeline,
                    &mut bills, &bill_dates, &dated_fees, &mut accrual_lines, &mut warnings,
                )?;
                if !closed_by_cr {
                    apply_dsi_principal_spilling_int_adjs_on(
                        d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                        &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx, &mut int_adj_idx,
                        &mut dsi_wbp_state, &mut dsi_stretch_carry, &paid_off_date, &mut dsi_prin_timeline,
                        &bill_dates, &mut accrual_lines,
                    )?;
                }
            }};
        }

        let mut dep_queue = init_dep_queue();
        loop {
            let pick_idx = dep_queue
                .len()
                .checked_sub(1)
                .filter(|&i| !on_due_date_mode || dep_queue[i].exec_date <= snapshot);
            let wake_only = pick_idx.is_none();
            let (eff_val, peek_is_adhoc, peek_id) = if let Some(pi) = pick_idx {
                (
                    dep_queue[pi].exec_date,
                    dep_queue[pi].dep.is_adhoc_refund,
                    dep_queue[pi].dep.id.as_str(),
                )
            } else if on_due_date_mode
                && dep_queue.iter().any(|q| q.was_held)
                && forward_refunds
                    .iter()
                    .enumerate()
                    .any(|(i, rf)| !processed_fwd_refund[i] && rf.eff <= snapshot)
            {
                (snapshot, false, "")
            } else {
                break;
            };
            let eff = &eff_val;
            let mut queue_changed = false;
            // #147 & #183: Execute any forward-dated cash refunds / ad-hoc refunds due before this deposit (or linked/matching same-day).
            loop {
                let next_i = (0..forward_refunds.len()).find(|&i| {
                    if processed_fwd_refund[i] {
                        return false;
                    }
                    let rf = &forward_refunds[i];
                    if wake_only {
                        rf.eff <= snapshot
                    } else if peek_is_adhoc {
                        rf.eff < *eff || rf.adhoc_dep.is_some_and(|ad| ad.id == peek_id)
                    } else {
                        rf.eff < *eff
                            || (rf.eff == *eff
                                && rf.linked_dep_id.as_deref().is_some_and(|lid| {
                                    deposit_traces
                                        .iter()
                                        .any(|t| t.deposit_id == lid && t.applied_as_of_snapshot)
                                }))
                    }
                });
                let Some(ri) = next_i else { break; };
                processed_fwd_refund[ri] = true;
                let rf_ev = &forward_refunds[ri];
                if try_refund_held_deposit(
                    rf_ev,
                    &mut dep_queue,
                    &mut deposit_traces,
                    &mut total_refunded_cents,
                    dsi_principal,
                )? {
                    queue_changed = true;
                    break;
                }
                let ref_d = rf_ev.eff;
                mark_later_skip_months(ref_d, &bills, &bill_dates);
                while dsi_rf_lc_idx < dsi_lifecycle_dates.len() && dsi_lifecycle_dates[dsi_rf_lc_idx] < ref_d {
                    let d = dsi_lifecycle_dates[dsi_rf_lc_idx];
                    dsi_rf_lc_idx += 1;
                    if d >= dsi_cursor {
                        advance_dsi_to(
                            d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                            &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                            &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut dsi_prin_timeline,
                            &mut accrual_lines,
                        )?;
                    }
                    let before_p = dsi_principal;
                    apply_int_adjs_up_to(d, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest)?;
                    // Issue #171: Money-moving changes (partial FORGIVE, ADD_TO_PRINCIPAL, SET_ASIDE, MODIFY Phase A)
                    // stay effective before a refund; schedule rebuilds (forgiveRemaining, MODIFY Phase B, FREQUENCY,
                    // RE_AGE, payment recalculation) wait until after the refund.
                    while forgive_idx < forgive_events.len()
                        && forgive_events[forgive_idx].0 <= d
                        && !forgive_events[forgive_idx].5
                    {
                        let fd = forgive_events[forgive_idx].0;
                        apply_forgiveness_up_to(
                            fd, true, &mut forgive_idx, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                            &mut dsi_at_end_deferred_int, &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                            &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut total_forgiven_cents,
                            &mut paid_off_date, &mut dated_fees, &mut bills, &mut dsi_prin_timeline, &mut set_aside_cents,
                            &mut accrual_lines,
                        )?;
                    }
                    apply_dsi_cap_and_set_aside_up_to(
                        d, false, &mut cap_idx, &mut sa_idx, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                        &mut dsi_at_end_deferred_int, &mut dsi_at_end_released, &mut set_aside_cents,
                        &mut total_capitalized_principal_cents, &mut total_set_aside_from_principal_cents,
                        &mut total_set_aside_from_interest_cents, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                        &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut bills, &mut dsi_prin_timeline,
                        &mut dated_fees, &mut accrual_lines,
                    )?;
                    for (mi, mev) in modify_events.iter().enumerate().skip(modify_idx) {
                        if mev.eff > d {
                            break;
                        }
                        if d >= dsi_cursor {
                            advance_dsi_to(
                                d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                                &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                                &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut dsi_prin_timeline,
                                &mut accrual_lines,
                            )?;
                        }
                        apply_int_adjs_up_to(d, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest)?;
                        settle_modify_phase_a(
                            mi, &mut dsi_principal, &mut dsi_unpaid_interest,
                            Some(&mut dsi_at_end_deferred_int), &mut set_aside_cents,
                            &mut total_forgiven_cents, &mut total_capitalized_principal_cents,
                            &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents,
                        )?;
                        dsi_stretch_carry = None;
                    }
                    if dsi_principal != before_p {
                        dsi_stretch_carry = None;
                        dsi_prin_timeline.push((d, dsi_principal));
                        principal_moves.borrow_mut().push((d, dsi_principal - before_p));
                    }
                }
                if ref_d >= dsi_cursor {
                    advance_dsi_to(
                        ref_d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                        &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                        &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut dsi_prin_timeline,
                        &mut accrual_lines,
                    )?;
                }
                for (md, amt) in bal_mod_reopens_dsi.borrow_mut().drain(..) {
                    if let Some(po_d) = paid_off_date {
                        settled_on_any = settled_on_any.or(Some(po_d));
                        reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                        paid_off_date = None;
                        rebuild_reopened_bills_after_payoff(
                            po_d, md, amt, 0, true, false, active_regular_pmt,
                            input.billing_model, input.convention, input.rounding_mode,
                            use_anchor_for_conv, effective_first_anchor,
                            effective_base_rate_m, &rate_overrides_m, &anchor_schedule.borrow(),
                            &period_anchor_days, &period_freqs_cell.borrow(), &period_sm_pairs_cell.borrow(), active_freq_cell.get(),
                            active_sm_pair, false, &mut bills, &bill_dates,
                            &mut deposit_traces, &mut bill_reopen_due_floor, &rate_timeline,
                        )?;
                    }
                }
                let was_paid_off = dsi_principal == 0 && set_aside_cents == 0 && dsi_unpaid_interest <= 0;
                let nsc_rf = non_slice_credits_for(&bills);
                sync_bill_payment_slices_to_totals(&mut bills, &mut deposit_traces, &nsc_rf);
                split_bill_lines_like_payments(&mut bills, &mut deposit_traces);
                let rf_out = apply_cash_refund_event(
                    input,
                    ref_d,
                    &rf_ev.refund,
                    rf_ev.linked_dep_id.as_deref(),
                    rf_ev.adhoc_dep,
                    was_paid_off,
                    dsi_principal,
                    &mut total_refunded_cents,
                    &mut total_overpayment_cents,
                    &mut deposit_traces,
                    &mut bills,
                    &bill_dates,
                    &mut bill_reopen_due_floor,
                    &mut dated_fees,
                    &mut bill_gap_credits.borrow_mut(),
                )?;
                let (rev_prin, rev_int) = (rf_out.rev_prin, rf_out.rev_int);
                if rev_prin > 0 || rev_int > 0 {
                    let po_prev = paid_off_date;
                    if was_paid_off && settled_on_any.is_none() {
                        settled_on_any = po_prev.or(Some(ref_d));
                    }
                    if was_paid_off {
                        reopened_on_any = Some(reopened_on_any.map_or(ref_d, |e| e.max(ref_d)));
                        paid_off_date = None;
                    }
                    dsi_principal = checked_add_i64(dsi_principal, rev_prin, "dsiRefundPrin")?;
                    dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, rev_int, "dsiRefundInt")?;
                    if rev_prin > 0 {
                        dsi_stretch_carry = None;
                        dsi_prin_timeline.push((ref_d, dsi_principal));
                        principal_moves.borrow_mut().push((ref_d, rev_prin));
                    }
                    if was_paid_off {
                        rebuild_reopened_bills_after_payoff(
                            po_prev.unwrap_or(ref_d), ref_d, rev_prin, rev_int, false,
                            paid_ahead_for_refund(rf_ev.linked_dep_id.as_deref()), active_regular_pmt,
                            input.billing_model, input.convention, input.rounding_mode,
                            use_anchor_for_conv, effective_first_anchor,
                            effective_base_rate_m, &rate_overrides_m, &anchor_schedule.borrow(),
                            &period_anchor_days, &period_freqs_cell.borrow(), &period_sm_pairs_cell.borrow(), active_freq_cell.get(),
                            active_sm_pair, false, &mut bills, &bill_dates,
                            &mut deposit_traces, &mut bill_reopen_due_floor, &rate_timeline,
                        )?;
                    } else if rev_prin > 0 {
                        refresh_dsi_io_bills(&dsi_prin_timeline, &mut bills, &bill_dates, &is_io_bill, &period_anchor_days)?;
                    }
                }
                if on_due_date_mode && wake_held_deposit(&mut dep_queue, &bills, &bill_dates, ref_d) {
                    queue_changed = true;
                    break;
                }
            }
            if queue_changed || wake_only {
                continue;
            }
            let mut q = dep_queue.remove(pick_idx.unwrap());
            let eff_owned = q.exec_date;
            let eff = &eff_owned;
            let dep = q.dep;
            if dep.is_adhoc_refund {
                continue;
            }
            if !q.initial_refund_counted {
                q.returned_as_of = deposit_returned_as_of(dep, snapshot, as_known_on)?;
                for r in &dep.refunds {
                    if !event_known_on(&r.entered_date, as_known_on)? {
                        continue;
                    }
                    if Ymd::parse(&r.effective_date).is_some_and(|d| {
                        d <= snapshot && (r.mode == RefundMode::BackdatedReversal || d <= q.orig_eff)
                    }) {
                        q.refunded_as_of =
                            checked_add_i64(q.refunded_as_of, r.amount_cents.max(0), "refundedCents")?;
                        q.active_refunds_as_of.push(r.clone());
                    }
                }
                q.initial_refund_counted = true;
                let applied_now_init =
                    dep.active && !q.returned_as_of && !dep.is_adhoc_refund && q.orig_eff <= snapshot;
                if applied_now_init {
                    total_refunded_cents =
                        checked_add_i64(total_refunded_cents, q.refunded_as_of, "totalRefundedCents")?;
                }
            }
            let returned_as_of = q.returned_as_of;
            let refunded_as_of = q.refunded_as_of;
            let active_refunds_as_of = q.active_refunds_as_of.clone();
            let net_cash = (dep.amount_cents - refunded_as_of).max(0);
            let applied_now = dep.active && !returned_as_of && !dep.is_adhoc_refund && *eff <= snapshot;

            if !applied_now || net_cash == 0 {
                deposit_traces.push(DepositAllocationTrace {
                    deposit_id: dep.id.clone(),
                    effective_date: eff.to_iso(),
                    channel: dep.channel.clone(),
                    note: dep.note.clone(),
                    gross_amount_cents: dep.amount_cents,
                    refunded_cents: refunded_as_of,
                    net_applied_cents: 0,
                    excess_to_principal_cents: 0,
                    unallocated_excess_cents: 0,
                    allocated_fees_cents: 0,
                    allocated_interest_cents: 0,
                    allocated_principal_cents: 0,
                    loan_principal_before_cents: dsi_principal,
                    loan_principal_after_cents: dsi_principal,
                    bills_touched: Vec::new(),
                    bill_allocations: Vec::new(),
                    refunds: active_refunds_as_of,
                    active: dep.active && !returned_as_of,
                    applied_as_of_snapshot: applied_now,
                    held_until_due_date: None,
                });
                continue;
            }
            if let Some(hook) = late_fee_hook.as_deref_mut() {
                flush_late_fee_cutoffs(
                    Some(*eff),
                    hook,
                    &bills,
                    &bill_dates,
                    dsi_principal,
                    &mut dated_fees,
                    false,
                )?;
            }

            // Process all lifecycle events strictly before `*eff` (plus same-day RE_AGE before payment) in phase order
            let run_same_day_lc = post_snapshot_dep_start.is_some_and(|s| q.seq >= s);
            while dsi_lc_idx < dsi_lifecycle_dates.len()
                && (if run_same_day_lc {
                    dsi_lifecycle_dates[dsi_lc_idx] <= *eff
                } else {
                    dsi_lifecycle_dates[dsi_lc_idx] < *eff
                })
            {
                let d = dsi_lifecycle_dates[dsi_lc_idx];
                dsi_lc_idx += 1;
                dsi_rf_lc_idx = dsi_rf_lc_idx.max(dsi_lc_idx);
                run_dsi_lifecycle_day!(d);
            }
            // Same-day partial FORGIVE (forgiveRemaining: false), ADD_TO_PRINCIPAL and SET_ASIDE come before today's payment (#134).
            apply_forgiveness_up_to(
                *eff, true, &mut forgive_idx, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                &mut dsi_at_end_deferred_int, &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut total_forgiven_cents,
                &mut paid_off_date, &mut dated_fees, &mut bills, &mut dsi_prin_timeline, &mut set_aside_cents,
                &mut accrual_lines,
            )?;
            // Same-day ADD_TO_PRINCIPAL and SET_ASIDE come before today's payment too (#134).
            apply_dsi_cap_and_set_aside_up_to(
                *eff, false, &mut cap_idx, &mut sa_idx, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                &mut dsi_at_end_deferred_int, &mut dsi_at_end_released, &mut set_aside_cents,
                &mut total_capitalized_principal_cents, &mut total_set_aside_from_principal_cents,
                &mut total_set_aside_from_interest_cents, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut bills, &mut dsi_prin_timeline,
                &mut dated_fees, &mut accrual_lines,
            )?;
            // Same-day RE_AGE clears prior missed bills before applying today's payment (#51)
            apply_re_age_up_to(
                *eff, &mut re_age_idx, &mut bills, &mut bill_dates, &mut deferred_carried_after,
                &mut next_bill_carried_after, &mut at_end_carried_after,
                &mut period_anchor_days, &mut is_io_bill, &mut warnings, post_last_bill_anchor, active_sm_pair,
            )?;

            // Early installment rule (#36, #60, #75, #183): if ON_DUE_DATE and payment arrives before
            // next unpaid due date, re-park it in `dep_queue` at `next_due` so any refund or other event
            // while it waits executes chronologically before it ever touches a bill.
            let effective_accrual_date = *eff;
            if input.early_installments == EarlyInstallmentRule::OnDueDate && dep.apply_to.is_empty() {
                if let Some((bi, _)) = bills.iter().enumerate().find(|(_, b)| b.remaining_due_cents > 0) {
                    let next_due = bill_dates[bi].1;
                    if *eff < next_due && net_cash <= bills[bi].remaining_due_cents {
                        q.exec_date = next_due;
                        q.was_held = true;
                        park_deposit(&mut dep_queue, q);
                        continue;
                    }
                }
            }

            if effective_accrual_date >= dsi_cursor {
                advance_dsi_to(
                    effective_accrual_date,
                    &mut dsi_principal,
                    &mut dsi_unpaid_interest,
                    &mut dsi_at_end_deferred_int,
                    &mut dsi_at_end_released,
                    &mut dsi_cursor,
                    &mut dsi_bal_mod_idx,
                    &mut dsi_wbp_state,
                    &mut dsi_stretch_carry,
                    &bill_dates,
                    &mut dsi_prin_timeline,
                    &mut accrual_lines,
                )?;
            }
            // A deposit terminates the current PER_PAYMENT stretch (fresh carry starts after this payment).
            // Under KEEP_FRACTION (#145 Missing #8), retain the fractional cent while unpaid interest remains.
            if input.interest_rounding_rule != DsiInterestRoundingRule::KeepFraction {
                dsi_stretch_carry = None;
            }
            let before_dep_adj_p = dsi_principal;
            apply_int_adjs_up_to(
                effective_accrual_date,
                &mut int_adj_idx,
                &mut dsi_principal,
                &mut dsi_unpaid_interest,
            )?;
            if dsi_principal < before_dep_adj_p {
                dsi_stretch_carry = None;
                dsi_prin_timeline.push((effective_accrual_date, dsi_principal));
                principal_moves.borrow_mut().push((effective_accrual_date, -(before_dep_adj_p - dsi_principal)));
            }
            let _ = try_close_dsi_by_credit_on(
                effective_accrual_date, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx, &mut int_adj_idx,
                &mut dsi_wbp_state, &mut dsi_stretch_carry, &mut set_aside_cents,
                &mut unused_interest_credit_cents, &mut paid_off_date, &mut dsi_prin_timeline,
                &mut bills, &bill_dates, &dated_fees, &mut accrual_lines, &mut warnings,
            )?;
            // Refresh IO bills on real principal before reconciling payment (#97)
            for (md, amt) in bal_mod_reopens_dsi.borrow_mut().drain(..) {
                if let Some(po_d) = paid_off_date {
                    settled_on_any = settled_on_any.or(Some(po_d));
                    reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                    paid_off_date = None;
                    rebuild_reopened_bills_after_payoff(
                        po_d, md, amt, 0, true, false, active_regular_pmt,
                        input.billing_model, input.convention, input.rounding_mode,
                        use_anchor_for_conv, effective_first_anchor,
                        effective_base_rate_m, &rate_overrides_m, &anchor_schedule.borrow(),
                        &period_anchor_days, &period_freqs_cell.borrow(), &period_sm_pairs_cell.borrow(), active_freq_cell.get(),
                        active_sm_pair, false, &mut bills, &bill_dates,
                        &mut deposit_traces, &mut bill_reopen_due_floor, &rate_timeline,
                    )?;
                }
            }
            refresh_dsi_io_bills(&dsi_prin_timeline, &mut bills, &bill_dates, &is_io_bill, &period_anchor_days)?;

            // Snapshot bill remaining balances BEFORE this deposit for #48 fee-gap check
            let bill_rem_before: Vec<i64> = bills.iter().map(|b| b.remaining_due_cents).collect();

            let loan_prin_before = dsi_principal;
            let mut remaining = net_cash;
            let mut dep_fees = 0i64;
            let mut dep_int = 0i64;
            let mut dep_prin = 0i64;
            let mut touched: Vec<u32> = Vec::new();
            let mut bill_allocs: Vec<DepositBillAllocation> = Vec::new();

            let active_buckets: Vec<String> = if !dep.apply_to.is_empty() {
                dep.apply_to.clone()
            } else if input.allocation_strategy == AllocationStrategy::CustomOrder {
                default_waterfall.clone()
            } else {
                vec!["FEES".into(), "INTEREST".into(), "PRINCIPAL".into()]
            };
            let is_principal_only = active_buckets.len() == 1 && active_buckets[0] == "PRINCIPAL";

            // The payoff quote leaves out the fee of a bill that is open but not due yet (`preBillDays`); so does a payoff.
            let mut is_payoff = false;
            // Issue #51 (AT_END) & #150 (unused interest credit): if this payment is a full payoff including at_end_deferred_int, release it now!
            if !is_principal_only && (dsi_principal > 0 || set_aside_cents > 0) {
                let fees_now = sum_unpaid_fees_at(*eff, &bills, &bill_dates, &dated_fees)?;
                let net_int_for_payoff =
                    checked_add_i64(dsi_unpaid_interest, dsi_at_end_deferred_int, "dsiPayoffNeed")?;
                let prin_and_sa = checked_add_i64(dsi_principal, set_aside_cents, "dsiPayoffNeed")?;
                let excess_int_credit = (-net_int_for_payoff).max(0).min(prin_and_sa);
                let need_with_at_end = checked_add_i64(
                    checked_add_i64(fees_now, net_int_for_payoff.max(0), "dsiPayoffNeed")?,
                    prin_and_sa - excess_int_credit,
                    "dsiPayoffNeed",
                )?;
                let pays_all_dsi = active_buckets.iter().any(|b| b == "PRINCIPAL")
                    && (active_buckets.iter().any(|b| b == "INTEREST")
                        || net_int_for_payoff <= 0)
                    && (active_buckets.iter().any(|b| b == "FEES") || fees_now == 0);
                let reb_eff = if pays_all_dsi
                    && input.origination_fee_rebate_method != OriginationFeeRebateMethod::None
                    && input.origination_fee_cents > 0
                {
                    let all_due_y: Vec<Ymd> = bill_dates.iter().map(|&(_, d)| d).collect();
                    calc_origination_fee_rebate(
                        input.origination_fee_rebate_method,
                        input.origination_fee_cents,
                        start,
                        all_due_y.last().copied(),
                        &all_due_y,
                        *eff,
                        input.rounding_mode,
                    )?
                    .min(need_with_at_end)
                } else {
                    0
                };
                if pays_all_dsi && net_cash >= need_with_at_end - reb_eff {
                    is_payoff = true;
                    if dsi_at_end_deferred_int > 0 {
                        dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, dsi_at_end_deferred_int, "dsiUnpaidInterestCents")?;
                        dsi_at_end_deferred_int = 0;
                        dsi_at_end_released = true;
                    }
                    let raw_credit = (-dsi_unpaid_interest).max(0);
                    let applied_credit = raw_credit.min(prin_and_sa);
                    emit_credit_exceeds_balance_warning(
                        &mut warnings,
                        Some(dep.id.clone()),
                        *eff,
                        raw_credit,
                        prin_and_sa,
                        applied_credit,
                    );
                    if applied_credit > 0 {
                        unused_interest_credit_cents = checked_add_i64(
                            unused_interest_credit_cents,
                            applied_credit,
                            "unusedInterestCreditCents",
                        )?;
                        dsi_unpaid_interest = 0;
                        dep_int = checked_sub_i64(dep_int, applied_credit, "depositInterestCreditCents")?;
                        remaining = checked_add_i64(remaining, applied_credit, "dsiPayoffCreditBudget")?;
                    }
                    if reb_eff > 0 {
                        let max_prin_reb = (dsi_principal + set_aside_cents - applied_credit).max(0);
                        let off_p = reb_eff.min(dsi_principal).min(max_prin_reb);
                        dsi_principal -= off_p;
                        let mut r_left = reb_eff - off_p;
                        let max_sa_reb = (max_prin_reb - off_p).max(0);
                        if r_left > 0 && set_aside_cents > 0 && max_sa_reb > 0 {
                            let off_s = r_left.min(set_aside_cents).min(max_sa_reb);
                            set_aside_cents -= off_s;
                            r_left -= off_s;
                        }
                        if r_left > 0 && dsi_unpaid_interest > 0 {
                            let off_i = r_left.min(dsi_unpaid_interest);
                            dsi_unpaid_interest -= off_i;
                        }
                        settled_origination_fee_rebate_cents = reb_eff;
                    }
                }
            }

            for bucket in &active_buckets {
                if remaining <= 0 {
                    break;
                }
                match bucket.as_str() {
                    "FEES" => {
                        // 1. Dated fees owed on or before `eff` (oldest first, #33)
                        for df in &mut dated_fees {
                            if remaining <= 0 {
                                break;
                            }
                            if df.effective_date > *eff {
                                continue;
                            }
                            if df.waived_date.is_some_and(|wd| *eff >= wd) {
                                continue;
                            }
                            let fee_due = (df.amount_cents - df.paid_cents).max(0);
                            let pf = remaining.min(fee_due);
                            if pf > 0 {
                                remaining -= pf;
                                df.paid_cents = checked_add_i64(df.paid_cents, pf, "datedFeePaidCents")?;
                                df.paid_by.push(dep.id.clone());
                                dep_fees = checked_add_i64(dep_fees, pf, "depositFeesCents")?;
                            }
                        }
                        // 2. Per-term fees on bills that are OPEN on or before `eff` (#47!)
                        for (b, &(open_ymd, due_ymd)) in bills.iter_mut().zip(bill_dates.iter()) {
                            if remaining <= 0 {
                                break;
                            }
                            if open_ymd > *eff || (is_payoff && due_ymd > *eff) {
                                continue;
                            }
                            let fee_due = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                            let pf = remaining.min(fee_due);
                            if pf > 0 {
                                remaining -= pf;
                                b.paid_fees_cents = checked_add_i64(b.paid_fees_cents, pf, "paidFeesCents")?;
                                b.total_paid_cents = checked_add_i64(b.total_paid_cents, pf, "billTotalPaidCents")?;
                                b.remaining_due_cents = (b.remaining_due_cents - pf).max(0);
                                b.payments.push(BillPaymentSlice {
                                    deposit_id: dep.id.clone(),
                                    effective_date: eff.to_iso(),
                                    allocated_fees_cents: pf,
                                    allocated_interest_cents: 0,
                                    allocated_principal_cents: 0,
                                    total_cents: pf,
                                });
                                dep_fees = checked_add_i64(dep_fees, pf, "depositFeesCents")?;
                                if !touched.contains(&b.bill_no) {
                                    touched.push(b.bill_no);
                                }
                                bill_allocs.push(DepositBillAllocation {
                                    bill_no: b.bill_no,
                                    due_date: b.due_date.clone(),
                                    allocated_fees_cents: pf,
                                    allocated_interest_cents: 0,
                                    allocated_principal_cents: 0,
                                    total_cents: pf,
                                    bill_remaining_after_cents: b.remaining_due_cents,
                                });
                            }
                        }
                    }
                    "INTEREST" => {
                        let int_owed = dsi_unpaid_interest.max(0);
                        let pi = remaining.min(int_owed);
                        dsi_unpaid_interest -= pi;
                        remaining -= pi;
                        dep_int = checked_add_i64(dep_int, pi, "depositInterestCents")?;
                    }
                    "PRINCIPAL" => {
                        let pp1 = remaining.min(dsi_principal);
                        dsi_principal -= pp1;
                        remaining -= pp1;
                        let pp2 = if remaining > 0 && set_aside_cents > 0 {
                            let s = remaining.min(set_aside_cents);
                            set_aside_cents -= s;
                            remaining -= s;
                            s
                        } else {
                            0
                        };
                        let pp = checked_add_i64(pp1, pp2, "depositPrincipalCents")?;
                        dep_prin = checked_add_i64(dep_prin, pp, "depositPrincipalCents")?;
                        if pp1 > 0 {
                            dsi_prin_timeline.push((effective_accrual_date, dsi_principal));
                        }
                    }
                    _ => unreachable!("buckets validated upfront"),
                }
            }
            // `AT_END` interest bears no interest: cash left once principal and set-aside are paid goes to it (#123, #128).
            if !is_principal_only
                && remaining > 0
                && dsi_at_end_deferred_int > 0
                && dsi_principal == 0
                && set_aside_cents == 0
                && active_buckets.iter().any(|b| b == "INTEREST")
            {
                let pi_ae = remaining.min(dsi_at_end_deferred_int);
                dsi_at_end_deferred_int -= pi_ae;
                remaining -= pi_ae;
                dep_int = checked_add_i64(dep_int, pi_ae, "depositInterestCents")?;
            }

            // Reconcile applied payment cash against scheduled bill installment obligations (#29, #31, #32, #36)
            let dep_excess_to_prin = match dep.excess_to {
                Some(DepositExcessPolicy::Principal) => true,
                Some(DepositExcessPolicy::NextBills) => false,
                None => input.convert_excess_to_principal,
            };

            let per_term_fees_this_dep: i64 = bill_allocs.iter().map(|a| a.allocated_fees_cents).sum();
            let dated_fees_this_dep = (dep_fees - per_term_fees_this_dep).max(0);
            let mut bill_budget = if is_principal_only {
                // Issue #36 / Loan A6: principal-only payment never satisfies an installment bill
                0i64
            } else {
                // Issue #48: apply interest + principal cash to bills first; dated fees ONLY fill fee-created gaps!
                checked_add_i64(dep_int, dep_prin, "dsiBillBudgetCents")?.max(0)
            };

            let paid_on = eff.to_iso();
            let bill_order: Vec<usize> = match input.allocation_strategy {
                AllocationStrategy::Lifo => {
                    // Issue #31: compare against payment date `paid_on`, NEVER `snapshot_date`
                    let mut due_now: Vec<usize> = (0..bills.len())
                        .filter(|&i| {
                            bills[i].remaining_due_cents > 0
                                && bills[i].due_date.as_str() <= paid_on.as_str()
                        })
                        .rev()
                        .collect();
                    let mut future: Vec<usize> = (0..bills.len())
                        .filter(|&i| {
                            bills[i].remaining_due_cents > 0
                                && bills[i].due_date.as_str() > paid_on.as_str()
                        })
                        .collect();
                    due_now.append(&mut future);
                    due_now
                }
                _ => bills_covered(&bills, &bill_dates, *eff, dep_excess_to_prin),
            };

            let prin_before_int = active_buckets
                .iter()
                .position(|s| s == "PRINCIPAL")
                .is_some_and(|pp| {
                    active_buckets
                        .iter()
                        .position(|s| s == "INTEREST")
                        .is_none_or(|ip| pp < ip)
                });
            let mut int_left = if is_principal_only { 0 } else { dep_int };
            let mut prin_left = if is_principal_only { 0 } else { dep_prin };

            for &bi in &bill_order {
                if bill_budget <= 0 {
                    break;
                }
                let b = &mut bills[bi];
                if b.remaining_due_cents <= 0 {
                    continue;
                }
                let (pi, pp) = if prin_before_int {
                    let f_rem_in_total = if input.fees_count_toward_delinquency {
                        (b.scheduled_fees_cents - b.paid_fees_cents).max(0)
                    } else {
                        0
                    };
                    let cap = bill_budget.min((b.remaining_due_cents - f_rem_in_total).max(0));
                    let pp = cap.min(prin_left);
                    prin_left -= pp;
                    let pi = (cap - pp).min(int_left);
                    int_left -= pi;
                    (pi, pp)
                } else {
                    let cap = bill_budget.min(b.remaining_due_cents);
                    let i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                    let p_rem = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                    let pi = cap.min(i_rem);
                    let pp = (cap - pi).min(p_rem);
                    (pi, pp)
                };
                let spent = checked_add_i64(pi, pp, "dsiBillSpentCents")?;
                bill_budget -= spent;
                if spent > 0 {
                    b.paid_interest_cents = checked_add_i64(b.paid_interest_cents, pi, "paidInterestCents")?;
                    b.paid_principal_cents = checked_add_i64(b.paid_principal_cents, pp, "paidPrincipalCents")?;
                    b.total_paid_cents = checked_add_i64(b.total_paid_cents, spent, "billTotalPaidCents")?;
                    b.remaining_due_cents = (b.remaining_due_cents - spent).max(0);
                    if let Some(last_slice) = b.payments.last_mut().filter(|s| s.deposit_id == dep.id) {
                        last_slice.allocated_interest_cents =
                            checked_add_i64(last_slice.allocated_interest_cents, pi, "sliceIntCents")?;
                        last_slice.allocated_principal_cents =
                            checked_add_i64(last_slice.allocated_principal_cents, pp, "slicePrinCents")?;
                        last_slice.total_cents = checked_add_i64(last_slice.total_cents, spent, "sliceTotalCents")?;
                    } else {
                        b.payments.push(BillPaymentSlice {
                            deposit_id: dep.id.clone(),
                            effective_date: eff.to_iso(),
                            allocated_fees_cents: 0,
                            allocated_interest_cents: pi,
                            allocated_principal_cents: pp,
                            total_cents: spent,
                        });
                    }
                    if !touched.contains(&b.bill_no) {
                        touched.push(b.bill_no);
                    }
                    if let Some(existing) = bill_allocs.iter_mut().find(|a| a.bill_no == b.bill_no) {
                        existing.allocated_interest_cents =
                            checked_add_i64(existing.allocated_interest_cents, pi, "billAllocInterestCents")?;
                        existing.allocated_principal_cents =
                            checked_add_i64(existing.allocated_principal_cents, pp, "billAllocPrincipalCents")?;
                        existing.total_cents = checked_add_i64(existing.total_cents, spent, "billAllocTotalCents")?;
                        existing.bill_remaining_after_cents = b.remaining_due_cents;
                    } else {
                        bill_allocs.push(DepositBillAllocation {
                            bill_no: b.bill_no,
                            due_date: b.due_date.clone(),
                            allocated_fees_cents: 0,
                            allocated_interest_cents: pi,
                            allocated_principal_cents: pp,
                            total_cents: spent,
                            bill_remaining_after_cents: b.remaining_due_cents,
                        });
                    }
                }
            }

            if !is_principal_only {
                let _ = credit_dated_fee_gaps(
                    &dep.id,
                    *eff,
                    net_cash,
                    if fees_only(dep) { 0 } else { dated_fees_this_dep },
                    0,
                    &bill_rem_before,
                    &bill_order,
                    &mut bills,
                    &bill_dates,
                )?;
            }

            let net_applied = checked_add_i64(
                checked_add_i64(dep_fees, dep_int, "netAppliedCents")?,
                dep_prin,
                "netAppliedCents",
            )?;
            let excess_prin_reported = if is_principal_only {
                dep_prin
            } else if dep_excess_to_prin {
                bill_budget.min(dep_prin)
            } else {
                0
            };
            total_overpayment_cents =
                checked_add_i64(total_overpayment_cents, remaining, "unallocatedOverpaymentCents")?;

            // Track exact paid-off date for DSI
            let mut fees_still_unpaid = 0i64;
            for df in &dated_fees {
                if df.effective_date <= *eff && df.waived_date.is_none_or(|w| *eff < w) {
                    fees_still_unpaid += (df.amount_cents - df.paid_cents).max(0);
                }
            }
            for (b, &(_, due_y)) in bills.iter().zip(bill_dates.iter()) {
                if due_y <= *eff {
                    fees_still_unpaid += (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                }
            }
            if dsi_principal == 0
                && set_aside_cents == 0
                && dsi_unpaid_interest == 0
                && dsi_at_end_deferred_int == 0
                && fees_still_unpaid == 0
                && paid_off_date.is_none()
            {
                paid_off_date = Some(*eff);
                drop_bill_fees_after_payoff(&mut bills, &bill_dates, *eff, input.fees_count_toward_delinquency);
            }
            if input.interest_rounding_rule == DsiInterestRoundingRule::KeepFraction
                && dsi_unpaid_interest <= 0
            {
                dsi_stretch_carry = None;
            }
            dsi_closing_stretch_origin = Some((effective_accrual_date, dsi_unpaid_interest, dsi_stretch_carry));

            deposit_traces.push(DepositAllocationTrace {
                deposit_id: dep.id.clone(),
                effective_date: effective_accrual_date.to_iso(),
                channel: dep.channel.clone(),
                note: dep.note.clone(),
                gross_amount_cents: dep.amount_cents,
                refunded_cents: refunded_as_of,
                net_applied_cents: net_applied,
                excess_to_principal_cents: excess_prin_reported,
                unallocated_excess_cents: remaining,
                allocated_fees_cents: dep_fees,
                allocated_interest_cents: dep_int,
                allocated_principal_cents: dep_prin,
                loan_principal_before_cents: loan_prin_before,
                loan_principal_after_cents: dsi_principal,
                bills_touched: touched,
                bill_allocations: bill_allocs,
                refunds: active_refunds_as_of,
                active: dep.active && !returned_as_of,
                applied_as_of_snapshot: true,
                held_until_due_date: None,
            });
        }
        // #183: Emit traces for any deposits still parked or future-dated past `snapshot`.
        dep_queue.sort_by_key(|q| (q.orig_eff, q.seq));
        for q in dep_queue {
            if q.dep.is_adhoc_refund {
                continue;
            }
            if q.was_held {
                let net = (q.dep.amount_cents - q.refunded_as_of).max(0);
                if net > 0 {
                    held_early_payments_cents = checked_add_i64(
                        held_early_payments_cents,
                        net,
                        "heldEarlyPaymentsCents",
                    )?;
                }
                deposit_traces.push(DepositAllocationTrace {
                    deposit_id: q.dep.id.clone(),
                    effective_date: q.orig_eff.to_iso(),
                    channel: q.dep.channel.clone(),
                    note: q.dep.note.clone(),
                    gross_amount_cents: q.dep.amount_cents,
                    refunded_cents: q.refunded_as_of,
                    net_applied_cents: 0,
                    excess_to_principal_cents: 0,
                    unallocated_excess_cents: 0,
                    allocated_fees_cents: 0,
                    allocated_interest_cents: 0,
                    allocated_principal_cents: 0,
                    loan_principal_before_cents: dsi_principal,
                    loan_principal_after_cents: dsi_principal,
                    bills_touched: Vec::new(),
                    bill_allocations: Vec::new(),
                    refunds: q.active_refunds_as_of,
                    active: q.dep.active && !q.returned_as_of,
                    applied_as_of_snapshot: net == 0,
                    held_until_due_date: if net > 0 { Some(q.exec_date.to_iso()) } else { None },
                });
            } else {
                let returned_as_of = deposit_returned_as_of(q.dep, snapshot, as_known_on)?;
                let mut active_refunds_as_of: Vec<ServicingRefund> = Vec::new();
                let mut refunded_as_of = 0i64;
                for r in &q.dep.refunds {
                    if !event_known_on(&r.entered_date, as_known_on)? {
                        continue;
                    }
                    if Ymd::parse(&r.effective_date).is_some_and(|d| {
                        d <= snapshot && (r.mode == RefundMode::BackdatedReversal || d <= q.orig_eff)
                    }) {
                        refunded_as_of =
                            checked_add_i64(refunded_as_of, r.amount_cents.max(0), "refundedCents")?;
                        active_refunds_as_of.push(r.clone());
                    }
                }
                deposit_traces.push(DepositAllocationTrace {
                    deposit_id: q.dep.id.clone(),
                    effective_date: q.orig_eff.to_iso(),
                    channel: q.dep.channel.clone(),
                    note: q.dep.note.clone(),
                    gross_amount_cents: q.dep.amount_cents,
                    refunded_cents: refunded_as_of,
                    net_applied_cents: 0,
                    excess_to_principal_cents: 0,
                    unallocated_excess_cents: 0,
                    allocated_fees_cents: 0,
                    allocated_interest_cents: 0,
                    allocated_principal_cents: 0,
                    loan_principal_before_cents: dsi_principal,
                    loan_principal_after_cents: dsi_principal,
                    bills_touched: Vec::new(),
                    bill_allocations: Vec::new(),
                    refunds: active_refunds_as_of,
                    active: q.dep.active && !returned_as_of,
                    applied_as_of_snapshot: false,
                    held_until_due_date: None,
                });
            }
        }

        // Apply all remaining lifecycle events on or before snapshot in exact phase order (#50, #96, #98, #99)
        // #147: Execute remaining DSI forward-dated cash refunds / ad-hoc refunds on or before snapshot.
        loop {
            let next_i = (0..forward_refunds.len())
                .find(|&i| !processed_fwd_refund[i] && forward_refunds[i].eff <= snapshot);
            let Some(ri) = next_i else { break; };
            processed_fwd_refund[ri] = true;
            let rf_ev = &forward_refunds[ri];
            let ref_d = rf_ev.eff;
            mark_later_skip_months(ref_d, &bills, &bill_dates);
            while dsi_rf_lc_idx < dsi_lifecycle_dates.len() && dsi_lifecycle_dates[dsi_rf_lc_idx] < ref_d {
                let d = dsi_lifecycle_dates[dsi_rf_lc_idx];
                dsi_rf_lc_idx += 1;
                if d >= dsi_cursor {
                    advance_dsi_to(
                        d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                        &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                        &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut dsi_prin_timeline,
                        &mut accrual_lines,
                    )?;
                }
                let before_p = dsi_principal;
                apply_int_adjs_up_to(d, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest)?;
                while forgive_idx < forgive_events.len()
                    && forgive_events[forgive_idx].0 <= d
                    && !forgive_events[forgive_idx].5
                {
                    let fd = forgive_events[forgive_idx].0;
                    apply_forgiveness_up_to(
                        fd, true, &mut forgive_idx, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                        &mut dsi_at_end_deferred_int, &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                        &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut total_forgiven_cents,
                        &mut paid_off_date, &mut dated_fees, &mut bills, &mut dsi_prin_timeline, &mut set_aside_cents,
                        &mut accrual_lines,
                    )?;
                }
                apply_dsi_cap_and_set_aside_up_to(
                    d, false, &mut cap_idx, &mut sa_idx, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                    &mut dsi_at_end_deferred_int, &mut dsi_at_end_released, &mut set_aside_cents,
                    &mut total_capitalized_principal_cents, &mut total_set_aside_from_principal_cents,
                    &mut total_set_aside_from_interest_cents, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                    &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut bills, &mut dsi_prin_timeline,
                    &mut dated_fees, &mut accrual_lines,
                )?;
                for (mi, mev) in modify_events.iter().enumerate().skip(modify_idx) {
                    if mev.eff > d {
                        break;
                    }
                    if d >= dsi_cursor {
                        advance_dsi_to(
                            d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                            &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                            &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut dsi_prin_timeline,
                            &mut accrual_lines,
                        )?;
                    }
                    apply_int_adjs_up_to(d, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest)?;
                    settle_modify_phase_a(
                        mi, &mut dsi_principal, &mut dsi_unpaid_interest,
                        Some(&mut dsi_at_end_deferred_int), &mut set_aside_cents,
                        &mut total_forgiven_cents, &mut total_capitalized_principal_cents,
                        &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents,
                    )?;
                    dsi_stretch_carry = None;
                }
                // Keep `anchor_schedule` synchronized for `FREQUENCY` events occurring before a forward refund (#205).
                if matches!(
                    input.convention,
                    DayCountConvention::Thirty360Us
                        | DayCountConvention::Thirty360
                        | DayCountConvention::ActualActualIcma
                ) {
                    for fe in frequency_events.iter().skip(frequency_idx) {
                        if fe.eff > d {
                            break;
                        }
                        let old_freq_rf = active_freq_cell.get();
                        let old_anchor_rf = post_last_bill_anchor;
                        let old_sm_rf = active_sm_pair;
                        let new_freq_rf = fe.payment_frequency;
                        let new_sm_rf = fe
                            .due_days
                            .unwrap_or_else(|| PaymentFrequency::default_semi_monthly_pair(fe.first_due.day));
                        let new_anchor_rf = fe.due_day.unwrap_or(if new_freq_rf == PaymentFrequency::SemiMonthly {
                            new_sm_rf[1]
                        } else {
                            fe.first_due.day
                        });
                        let new_anchor_rf = new_freq_rf.month_end_due_day(input.convention, new_anchor_rf, new_sm_rf);
                        let new_use_anchor_rf = matches!(
                            new_freq_rf,
                            PaymentFrequency::Monthly | PaymentFrequency::SemiMonthly
                        ) || input.convention == DayCountConvention::ActualActualIcma;
                        let fps_rf = bill_dates
                            .iter()
                            .rev()
                            .find(|&&(_, bd)| bd <= fe.eff)
                            .map(|&(_, bd)| bd)
                            .or_else(|| opening_parsed.as_ref().and_then(|po| po.current_period_start))
                            .or_else(|| opening_charged_through_cell.get())
                            .unwrap_or(schedule_start);
                        let fps_rf = last_agreement
                            .get()
                            .map(|(ad, _)| ad)
                            .filter(|&ad| ad > fps_rf && ad < fe.eff)
                            .unwrap_or(fps_rf);
                        let first_keeps_old_rf = (old_freq_rf != PaymentFrequency::SemiMonthly || old_sm_rf == new_sm_rf)
                            && old_freq_rf.is_whole_period(fps_rf, fe.first_due, old_anchor_rf, old_sm_rf);
                        let before_rf = code_before(fe.eff);
                        let code_rf = |is_first: bool| -> Option<u8> {
                            if input.convention == DayCountConvention::ActualActualIcma {
                                let (a_day, a_freq) = if is_first && first_keeps_old_rf {
                                    (old_anchor_rf, old_freq_rf)
                                } else {
                                    (new_anchor_rf, new_freq_rf)
                                };
                                Some(encode_icma_anchor(a_day, is_364_freq(a_freq)))
                            } else if input.convention == DayCountConvention::Thirty360Us {
                                if !new_use_anchor_rf {
                                    Some(encode_us30_anchor(0, new_anchor_rf >= 30))
                                } else if is_first {
                                    Some(encode_us30_anchor(
                                        new_anchor_rf,
                                        us30_rest_clamps_31st(before_rf, fe.eff, fe.first_due, new_anchor_rf),
                                    ))
                                } else {
                                    Some(encode_us30_anchor(new_anchor_rf, new_anchor_rf >= 30))
                                }
                            } else if new_use_anchor_rf {
                                Some(new_anchor_rf)
                            } else {
                                None
                            }
                        };
                        let mut asch = anchor_schedule.borrow_mut();
                        if first_keeps_old_rf {
                            asch.retain(|&(ad, _)| ad < fe.first_due);
                            let prev_c = asch.last().map(|&(_, c)| c);
                            if let Some(c1) = code_rf(false) {
                                if prev_c != Some(c1) {
                                    asch.push((fe.first_due, c1));
                                }
                            } else if input.convention == DayCountConvention::Thirty360 {
                                asch.push((fe.first_due, 0));
                            }
                        } else {
                            asch.retain(|&(ad, _)| ad < fe.eff);
                            if let Some(c0) = code_rf(true) {
                                asch.push((fe.eff, c0));
                                if let Some(c1) = code_rf(false) {
                                    if c1 != c0 {
                                        asch.push((fe.first_due, c1));
                                    }
                                }
                            } else if input.convention == DayCountConvention::Thirty360 {
                                asch.push((fe.eff, 0));
                            }
                        }
                    }
                }
                if dsi_principal != before_p {
                    dsi_stretch_carry = None;
                    dsi_prin_timeline.push((d, dsi_principal));
                    principal_moves.borrow_mut().push((d, dsi_principal - before_p));
                }
            }
            if ref_d >= dsi_cursor {
                advance_dsi_to(
                    ref_d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                    &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                    &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut dsi_prin_timeline,
                    &mut accrual_lines,
                )?;
            }
            for (md, amt) in bal_mod_reopens_dsi.borrow_mut().drain(..) {
                if let Some(po_d) = paid_off_date {
                    settled_on_any = settled_on_any.or(Some(po_d));
                    reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                    paid_off_date = None;
                    rebuild_reopened_bills_after_payoff(
                        po_d, md, amt, 0, true, false, active_regular_pmt,
                        input.billing_model, input.convention, input.rounding_mode,
                        use_anchor_for_conv, effective_first_anchor,
                        effective_base_rate_m, &rate_overrides_m, &anchor_schedule.borrow(),
                        &period_anchor_days, &period_freqs_cell.borrow(), &period_sm_pairs_cell.borrow(), active_freq_cell.get(),
                        active_sm_pair, false, &mut bills, &bill_dates,
                        &mut deposit_traces, &mut bill_reopen_due_floor, &rate_timeline,
                    )?;
                }
            }
            let was_paid_off = dsi_principal == 0 && set_aside_cents == 0 && dsi_unpaid_interest <= 0;
            let nsc_rf = non_slice_credits_for(&bills);
            sync_bill_payment_slices_to_totals(&mut bills, &mut deposit_traces, &nsc_rf);
            split_bill_lines_like_payments(&mut bills, &mut deposit_traces);
            let rf_out = apply_cash_refund_event(
                input,
                ref_d,
                &rf_ev.refund,
                rf_ev.linked_dep_id.as_deref(),
                rf_ev.adhoc_dep,
                was_paid_off,
                dsi_principal,
                &mut total_refunded_cents,
                &mut total_overpayment_cents,
                &mut deposit_traces,
                &mut bills,
                &bill_dates,
                &mut bill_reopen_due_floor,
                &mut dated_fees,
                &mut bill_gap_credits.borrow_mut(),
            )?;
            let (rev_prin, rev_int) = (rf_out.rev_prin, rf_out.rev_int);
            if rev_prin > 0 || rev_int > 0 {
                let po_prev = paid_off_date;
                if was_paid_off && settled_on_any.is_none() {
                    settled_on_any = po_prev.or(Some(ref_d));
                }
                if was_paid_off {
                    reopened_on_any = Some(reopened_on_any.map_or(ref_d, |e| e.max(ref_d)));
                    paid_off_date = None;
                }
                dsi_principal = checked_add_i64(dsi_principal, rev_prin, "dsiRefundPrin")?;
                dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, rev_int, "dsiRefundInt")?;
                if rev_prin > 0 {
                    dsi_stretch_carry = None;
                    dsi_prin_timeline.push((ref_d, dsi_principal));
                    principal_moves.borrow_mut().push((ref_d, rev_prin));
                }
                if was_paid_off {
                    rebuild_reopened_bills_after_payoff(
                        po_prev.unwrap_or(ref_d), ref_d, rev_prin, rev_int, false,
                        paid_ahead_for_refund(rf_ev.linked_dep_id.as_deref()), active_regular_pmt,
                        input.billing_model, input.convention, input.rounding_mode,
                        use_anchor_for_conv, effective_first_anchor,
                        effective_base_rate_m, &rate_overrides_m, &anchor_schedule.borrow(),
                        &period_anchor_days, &period_freqs_cell.borrow(), &period_sm_pairs_cell.borrow(), active_freq_cell.get(),
                        active_sm_pair, false, &mut bills, &bill_dates,
                        &mut deposit_traces, &mut bill_reopen_due_floor, &rate_timeline,
                    )?;
                } else if rev_prin > 0 {
                    refresh_dsi_io_bills(&dsi_prin_timeline, &mut bills, &bill_dates, &is_io_bill, &period_anchor_days)?;
                }
            }
        }
        while dsi_lc_idx < dsi_lifecycle_dates.len() && dsi_lifecycle_dates[dsi_lc_idx] <= snapshot {
            let d = dsi_lifecycle_dates[dsi_lc_idx];
            dsi_lc_idx += 1;
            run_dsi_lifecycle_day!(d);
        }

        if let Some(hook) = late_fee_hook {
            flush_late_fee_cutoffs(
                None,
                hook,
                &bills,
                &bill_dates,
                dsi_principal,
                &mut dated_fees,
                false,
            )?;
        }

        let pre_snap_interest_to = (dsi_cursor, dsi_unpaid_interest, dsi_at_end_deferred_int);
        let pre_snap_carry = dsi_stretch_carry;
        let pre_snap_prin = dsi_principal;
        let pre_snap_bm = dsi_bal_mod_idx;
        let pre_snap_ia = int_adj_idx;
        if let Some((range_through, out_slot)) = payoff_out.as_mut() {
            if held_early_payments_cents == 0 {
                let span = snapshot.days_between(*range_through);
                let mut pr_days = Vec::with_capacity((span + 1) as usize);
                let mut pr_lines = Vec::new();
                let mut pr_tl = dsi_prin_timeline.clone();
                for offset in 0..=span {
                    let d = snapshot.add_days(offset);
                    let mut p = dsi_principal;
                    let mut ui = dsi_unpaid_interest;
                    let mut ae = dsi_at_end_deferred_int;
                    let mut ae_rel = dsi_at_end_released;
                    let mut cur = dsi_cursor;
                    let mut bm = dsi_bal_mod_idx;
                    let mut wbp = dsi_wbp_state.clone();
                    let mut sc = dsi_stretch_carry;
                    if d >= cur {
                        pr_lines.clear();
                        advance_dsi_to(
                            d, &mut p, &mut ui, &mut ae, &mut ae_rel, &mut cur, &mut bm,
                            &mut wbp, &mut sc, &bill_dates, &mut pr_tl, &mut pr_lines,
                        )?;
                    }
                    if ae > 0 {
                        ui = checked_add_i64(ui, ae, "dsiPayoffAtEndInt")?;
                    }
                    let excess_cr = (-ui).max(0).min(p);
                    let eff_i = ui.max(0);
                    let fees_d = sum_unpaid_fees_at(d, &bills, &bill_dates, &dated_fees)?;
                    let po = checked_add_i64(
                        checked_add_i64(p - excess_cr, eff_i, "payoffQuoteCents")?,
                        fees_d,
                        "payoffQuoteCents",
                    )?;
                    pr_days.push(PayoffScheduleDay {
                        date: d.to_iso(),
                        remaining_principal_cents: p,
                        accrued_interest_cents: eff_i,
                        unpaid_fees_cents: fees_d,
                        payoff_quote_cents: po,
                    });
                }
                **out_slot = Some(pr_days);
            }
        }
        if snapshot >= dsi_cursor {
            advance_dsi_to(
                snapshot,
                &mut dsi_principal,
                &mut dsi_unpaid_interest,
                &mut dsi_at_end_deferred_int,
                &mut dsi_at_end_released,
                &mut dsi_cursor,
                &mut dsi_bal_mod_idx,
                &mut dsi_wbp_state,
                &mut dsi_stretch_carry,
                &bill_dates,
                &mut dsi_prin_timeline,
                &mut accrual_lines,
            )?;
        }
        apply_int_adjs_up_to(
            snapshot,
            &mut int_adj_idx,
            &mut dsi_principal,
            &mut dsi_unpaid_interest,
        )?;
        for (md, amt) in bal_mod_reopens_dsi.borrow_mut().drain(..) {
            if let Some(po_d) = paid_off_date {
                settled_on_any = settled_on_any.or(Some(po_d));
                reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                paid_off_date = None;
                rebuild_reopened_bills_after_payoff(
                    po_d, md, amt, 0, true, false, active_regular_pmt,
                    input.billing_model, input.convention, input.rounding_mode,
                    use_anchor_for_conv, effective_first_anchor,
                    effective_base_rate_m, &rate_overrides_m, &anchor_schedule.borrow(),
                    &period_anchor_days, &period_freqs_cell.borrow(), &period_sm_pairs_cell.borrow(), active_freq_cell.get(),
                    active_sm_pair, false, &mut bills, &bill_dates,
                    &mut deposit_traces, &mut bill_reopen_due_floor, &rate_timeline,
                )?;
            }
        }
        refresh_dsi_io_bills(&dsi_prin_timeline, &mut bills, &bill_dates, &is_io_bill, &period_anchor_days)?;
        // Preserve unsplit stretch origin for non-additive THIRTY_360_US PER_PAYMENT projection (#108).
        // Valid only when nothing broke the stretch after the last deposit, or after the start when nothing was paid yet.
        let crossed_skip_window = waived_skip_intervals
            .borrow()
            .iter()
            .chain(at_end_skip_intervals.borrow().iter())
            .any(|&(a, b)| b > pre_snap_interest_to.0 && a < snapshot);
        dsi_closing_stretch_origin = (dsi_bal_mod_idx == pre_snap_bm
            && int_adj_idx == pre_snap_ia
            && dsi_at_end_deferred_int == 0
            && dsi_principal > 0
            && !crossed_skip_window
            && dsi_closing_stretch_origin.is_none_or(|(sd, _, _)| sd == pre_snap_interest_to.0))
        .then_some((pre_snap_interest_to.0, pre_snap_interest_to.1, pre_snap_carry));
        let end_dsi_lr_ctx = if dsi_bal_mod_idx == pre_snap_bm && int_adj_idx == pre_snap_ia {
            LiveRecalcContext {
                real_principal: pre_snap_prin,
                interest_to: Some(pre_snap_interest_to),
                bal_mods_applied: pre_snap_bm,
                cur_set_aside: set_aside_cents,
                future_unpaid_dated_fees: 0,
                future_opening_int: 0,
                future_int_credit: 0,
                dsi_carry: pre_snap_carry,
            }
        } else {
            LiveRecalcContext {
                real_principal: dsi_principal,
                interest_to: Some((dsi_cursor, dsi_unpaid_interest, dsi_at_end_deferred_int)),
                bal_mods_applied: dsi_bal_mod_idx,
                cur_set_aside: set_aside_cents,
                future_unpaid_dated_fees: 0,
                future_opening_int: 0,
                future_int_credit: 0,
                dsi_carry: dsi_stretch_carry,
            }
        };
        take_advance_payment(snapshot, &mut active_regular_pmt);
        closing_regular_pmt = active_regular_pmt;
        apply_live_recalc_up_to(
            last_bill_date, false, &mut live_recalc_idx, &mut live_recalc_occurred, &mut active_regular_pmt,
            end_dsi_lr_ctx, &mut bills, &bill_dates, &mut deferred_carried_after,
            &mut next_bill_carried_after, &mut at_end_carried_after,
            &period_anchor_days, &is_io_bill,
        )?;
        // Capture closing handoff interest buckets cleanly without double-counting waiting skip interest (#117).
        let mut dsi_cb_unpaid = dsi_unpaid_interest;
        let last_billed_dsi = bill_dates
            .iter()
            .enumerate()
            .rev()
            .find(|(_, &(_, d))| d <= snapshot)
            .map(|(i, _)| i);
        let next_dsi_idx = last_billed_dsi.map_or(0, |i| i + 1);
        let raw_nb_dsi = last_billed_dsi.map_or(opening_next_bill_int, |li| {
            let is_io = |i: usize| is_io_bill.get(i).copied().unwrap_or(false);
            if is_io(li) && is_io(li + 1) {
                io_asks(li, &bills, &is_io_bill).1.max(0)
            } else {
                next_bill_carried_after.get(li).copied().unwrap_or(0)
            }
        });
        // A next bill that is skipped too asks for nothing and passes the interest on (#193).
        if raw_nb_dsi > 0
            && bills
                .get(next_dsi_idx)
                .is_none_or(|b| b.remaining_due_cents > 0 || b.total_due_cents == 0)
        {
            let paid_nb_int = bills
                .get(next_dsi_idx..)
                .and_then(|sl| sl.iter().find(|b| b.total_due_cents > 0))
                .map_or(0, |b| b.paid_interest_cents);
            let open_nb = (raw_nb_dsi - paid_nb_int).max(0).min(dsi_cb_unpaid.max(0));
            dsi_cb_unpaid = checked_sub_i64(dsi_cb_unpaid, raw_nb_dsi, "dsiClosingUnpaidInterestCents")?;
            closing_next_bill_int = raw_nb_dsi;
            closing_next_bill_paid_int = raw_nb_dsi - open_nb;
        }
        if dsi_at_end_deferred_int > 0 {
            closing_at_end_int = dsi_at_end_deferred_int;
            closing_at_end_int_for_snap = dsi_at_end_deferred_int;
            dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, dsi_at_end_deferred_int, "dsiUnpaidInterestCents")?;
        }
        if dsi_principal > 0 || set_aside_cents > 0 {
            paid_off_date = None;
        }
        dsi_neg_int_adj_credits = parsed_int_adjs[..int_adj_idx]
            .iter()
            .filter(|&&(_, _, a)| a.amount_cents < 0)
            .map(|&(_, _, a)| -a.amount_cents)
            .fold(0i64, i64::saturating_add);
        dsi_closing_unpaid_interest = dsi_cb_unpaid;
        // Issue #76: emit exact rational carry at snapshot (unless a rate transition occurs exactly on snapshot)
        let has_rate_change_on_snapshot = rate_overrides_m.iter().any(|&(d, _)| d == snapshot);
        dsi_closing_carry = if dsi_principal <= 0 || has_rate_change_on_snapshot {
            None
        } else if input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod {
            dsi_wbp_closing_state = Some(dsi_wbp_state.clone());
            dsi_wbp_state.to_carry()
        } else {
            dsi_stretch_carry
        };
    } else if input.billing_model == BillingModel::MonthlyOnBalance {
        // MONTHLY_ON_BALANCE ("flexible amortization", #44, #47-#56, #74, #75, #76, #77):
        // 1. On each due date, charge 1/ppy of annual rate on current principal (using rate at period start,
        //    or split by days per `partialMonths.{periodLength, extraPrincipal}` and per-deposit `extraPrincipalRule`).
        // 2. Payments cover fees, then interest already added, then unpaid principal.
        // 3. Before early-window/regular logic, compare payment against the day's payoff quote (#49, #74):
        //    - covers quote -> charge quote stub (or credit unused days if enabled) and close cleanly
        //    - covers principal but short of quote -> charge fees + stub interest to date, leave shortfall owed
        // 4. Regular payment arriving within `early_payment_window_days` before next due date (with no
        //    earlier unpaid interest/bill) pays that upcoming bill's full monthly interest.
        // 5. Skipped bills add $0 if `WAIVED`, defer to final bill if `AT_END`, or add 1 month otherwise (#51).
        let mut mob_next_bill_idx = onboarding_unpaid_count;
        let mut mob_last_assessed_date = opening_charged_through.unwrap_or(schedule_start);
        let opening_mob_anchor = mob_last_assessed_date;
        let opening_mob_split: Option<(Ymd, i64, Option<i64>)> = opening_parsed.as_ref().and_then(|po| {
            let sd_str = po.op.current_period_split_date.as_deref()?;
            let sd = Ymd::parse(sd_str)?;
            let pre = po.op.current_period_pre_split_interest_cents?;
            if sd >= opening_mob_anchor && sd <= po.as_of {
                Some((sd, pre, po.op.current_period_pre_split_whole_share_interest_cents))
            } else {
                None
            }
        });
        while mob_next_bill_idx < bill_dates.len() && bill_dates[mob_next_bill_idx].1 <= mob_last_assessed_date {
            mob_next_bill_idx += 1;
        }
        let mut mob_forgive_idx = 0usize;
        let mut mob_int_adj_idx = 0usize;
        let mut mob_cap_idx = 0usize;
        let mut mob_sa_idx = 0usize;
        // #187 Small #12: Track bills pre-assessed early inside `early_payment_window_days` so a full refund
        // before the bill's due date unwinds the premature whole-month interest assessment cleanly.
        // Tuple: (bi, prev_last_assessed, delta_ui, delta_ae, delta_ob, lines_start, lines_end, cap_idx, sa_idx, forgive_idx)
        type MobEarlyAssessedEntry = (usize, Ymd, i64, i64, i64, usize, usize, usize, usize, usize);
        let mut mob_early_assessed: Vec<MobEarlyAssessedEntry> = Vec::new();
        let mut mob_at_end_deferred_int = opening_at_end_int;
        let mut mob_at_end_released = false;
        if opening_next_bill_int > 0 {
            dsi_unpaid_interest = checked_add_i64(
                dsi_unpaid_interest,
                opening_next_bill_int,
                "mobOpeningNextBillInt",
            )?;
        }
        if opening_parsed.as_ref().is_some_and(|po| po.op.payments_left == 0) && mob_at_end_deferred_int > 0 {
            dsi_unpaid_interest = checked_add_i64(
                dsi_unpaid_interest,
                mob_at_end_deferred_int,
                "mobOpeningAtEndInt",
            )?;
            mob_at_end_deferred_int = 0;
            mob_at_end_released = true;
        }
        // Each entry: (date, principal_delta_cents, split_by_days_for_extra_principal) (#77)
        let mut mob_bal_mod_history: Vec<(Ymd, i64, bool)> = Vec::new();
        let mut mob_paid_off_early = false;
        let mob_period_by_days = input.partial_months.period_length_is_by_days();
        let mob_extra_by_days_default = input.partial_months.extra_principal_is_by_days();
        let mob_due_date_mode = input.regular_payments_count_from == RegularPaymentCountRule::DueDate;
        let init_mob_open_billed: i64 = if mob_due_date_mode {
            opening_parsed
                .as_ref()
                .filter(|po| po.op.payments_left > 0)
                .map(|po| {
                    po.op.open_billed_principal_cents.unwrap_or_else(|| {
                        po.op
                            .unpaid_bills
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
                .min(dsi_principal)
        } else {
            0
        };
        let mob_open_billed_prin = std::cell::Cell::new(init_mob_open_billed);
        let mob_basis = |prin: i64, next_bi: usize, total_bills: usize| -> i64 {
            if !mob_due_date_mode || next_bi >= total_bills {
                prin
            } else {
                (prin - mob_open_billed_prin.get()).max(0)
            }
        };
        let push_mob_basis_delta = |mod_hist: &mut Vec<(Ymd, i64, bool)>,
                                    d: Ymd,
                                    before_p: i64,
                                    after_p: i64,
                                    old_ob: i64,
                                    new_ob: i64,
                                    split: bool,
                                    _period_floor: Option<Ymd>,
                                    max_same_day_split_offset: i64| {
            let delta = if mob_due_date_mode {
                (after_p - new_ob).max(0) - (before_p - old_ob).max(0)
            } else {
                after_p - before_p
            };
            if delta < 0 && !split && max_same_day_split_offset > 0 {
                let mut pos_split = 0i64;
                for &(md, a, sp) in mod_hist.iter() {
                    if sp && md == d {
                        pos_split = (pos_split + a).max(0);
                    }
                }
                let offset = (-delta).min(pos_split).min(max_same_day_split_offset);
                if offset > 0 {
                    mod_hist.push((d, -offset, true));
                }
                let rem = delta + offset;
                if rem != 0 {
                    mod_hist.push((d, rem, false));
                }
            } else if delta != 0 {
                mod_hist.push((d, delta, split));
            }
        };

        let apply_mob_int_adjs_up_to = |up_to: Ymd,
                                        a_idx: &mut usize,
                                        prin: &mut i64,
                                        unpaid_int: &mut i64,
                                        mod_hist: &mut Vec<(Ymd, i64, bool)>|
         -> Result<(), String> {
            while *a_idx < parsed_int_adjs.len() && parsed_int_adjs[*a_idx].0 <= up_to {
                let (adj_d, _, adj) = parsed_int_adjs[*a_idx];
                *a_idx += 1;
                *unpaid_int = checked_add_i64(*unpaid_int, adj.amount_cents, "mobInterestAdjCents")?;
                if input.interest_adjustment_credit_to_principal && *unpaid_int < 0 {
                    let spill = (-*unpaid_int).min(*prin);
                    if spill > 0 {
                        let before_p = *prin;
                        let old_ob = mob_open_billed_prin.get();
                        *prin -= spill;
                        *unpaid_int += spill;
                        let new_ob = old_ob.min(*prin);
                        mob_open_billed_prin.set(new_ob);
                        push_mob_basis_delta(
                            mod_hist, adj_d, before_p, *prin, old_ob, new_ob,
                            mob_extra_by_days_default, None, 0,
                        );
                    }
                }
            }
            Ok(())
        };

        let mob_period_ppy_at = |bi: usize| -> u32 {
            period_freqs_cell
                .borrow()
                .get(bi)
                .copied()
                .unwrap_or(active_freq_cell.get())
                .periods_per_year_u32()
        };
        let mob_sm_cell = std::cell::Cell::new(active_sm_pair);
        // #192: A month skipped with `WAIVED` costs nothing from its first day on, including quotes,
        // payoffs, and changes before its due date.
        let in_waived_month = |from: Ymd, to: Ymd| {
            waived_skip_intervals
                .borrow()
                .iter()
                .any(|&(a, b)| a < to && b > from)
        };
        let wps_for_bill = |from_d: Ymd,
                            to_d: Ymd,
                            bi: usize,
                            b_list: &[ServicingBill],
                            bd_list: &[(Ymd, Ymd)],
                            pa_list: &[u8]|
         -> Option<(Ymd, Ymd, u32)> {
            let b = b_list.get(bi)?;
            let p_due = bd_list.get(bi)?.1;
            let p_start = Ymd::parse(&b.period_start)?;
            let pf = period_freqs_cell.borrow().get(bi).copied().unwrap_or(active_freq_cell.get());
            let p_anc = pa_list.get(bi).copied().unwrap_or(effective_first_anchor);
            let p_pair = period_sm_pairs_cell.borrow().get(bi).copied().unwrap_or(mob_sm_cell.get());
            mob_whole_period_share_at(
                from_d,
                to_d,
                p_start,
                p_due,
                pf,
                p_anc,
                p_pair,
                mob_forced_by_days.borrow().contains(&b.bill_no) || in_waived_month(p_start, p_due),
                rate_timeline.has_suspension_in(p_start, p_due),
            )
        };
        let mob_interest_by_days = |from_d: Ymd,
                                    to_d: Ymd,
                                    prin_at_to: i64,
                                    mod_hist: &[(Ymd, i64, bool)],
                                    cap_whole_period_ppy: Option<u32>,
                                    whole_period_share: Option<(Ymd, Ymd, u32)>,
                                    lines_opt: Option<&mut Vec<AccrualStretchLine>>,
                                    note: &str,
                                    split_out: Option<&mut Option<(Ymd, i64, Option<i64>)>>|
         -> Result<i64, String> {
            if prin_at_to <= 0 || to_d <= from_d {
                return Ok(0);
            }
            let (has_mid_split, eff_base_for_stub, eff_rates_for_stub) = mob_period_rate_plan(
                &rate_timeline,
                &rate_overrides_m,
                effective_base_rate_m,
                from_d,
                to_d,
                mob_period_by_days,
                None,
            );
            let start_rate_m = eff_base_for_stub;
            let mob_ppy = cap_whole_period_ppy.unwrap_or_else(|| {
                period_freqs_cell
                    .borrow()
                    .last()
                    .copied()
                    .unwrap_or(active_freq_cell.get())
                    .periods_per_year_u32()
            });
            let active_open_split: Option<(Ymd, i64)> = opening_mob_split
                .filter(|&(sd, _, _)| from_d == opening_mob_anchor && to_d >= sd)
                .map(|(sd, pre_dc, pre_wps)| {
                    (sd, if whole_period_share.is_some() { pre_wps.unwrap_or(pre_dc) } else { pre_dc })
                });
            let whole_month_cap = if !mob_period_by_days && !has_mid_split && active_open_split.is_none() && cap_whole_period_ppy.is_some() {
                let num = (prin_at_to as i128)
                    .checked_mul(start_rate_m as i128)
                    .ok_or_else(|| "MonthlyOnBalance whole-period cap overflow".to_string())?;
                let den = (mob_ppy as i128) * 1_000_000i128;
                Some(i128_to_i64_checked(
                    round_rational(num, den, input.rounding_mode),
                    "mobWholePeriodCapCents",
                )?)
            } else {
                None
            };
            // Issue #77, #107, #115, #141, #158: Only split across mid-period balance changes marked `split == true`.
            // Include `d == to_d` so a same-day extra/late payment never lowers interest for prior days!
            // After the last due date no whole month follows, so every change counts from its own date.
            let past_last_due = last_due_cell.get().is_some_and(|last| from_d >= last);
            let split_floor = active_open_split.map(|(sd, _)| sd).unwrap_or(from_d);
            let mut raw_mid_mods: Vec<(Ymd, i64)> = mod_hist
                .iter()
                .copied()
                .filter(|&(d, a, split)| (split || past_last_due) && a != 0 && d > split_floor && d <= to_d)
                .map(|(d, a, _)| (d, a))
                .collect();
            raw_mid_mods.sort_by_key(|&(d, _)| d);
            let mut mid_mods: Vec<(Ymd, i64)> = Vec::with_capacity(raw_mid_mods.len());
            for (d, a) in raw_mid_mods {
                if let Some(last) = mid_mods.last_mut().filter(|(ld, _)| *ld == d) {
                    last.1 = checked_add_i64(last.1, a, "mobPartialMidModCents")?;
                } else {
                    mid_mods.push((d, a));
                }
            }
            mid_mods.retain(|&(_, a)| a != 0);
            let eff_rates_for_stub: &[(Ymd, i64)] = &eff_rates_for_stub;

            if mid_mods.is_empty() && active_open_split.is_none() {
                let (mut acc, _) = mob_accrue_across_rates_and_anchors(
                    prin_at_to,
                    from_d,
                    to_d,
                    eff_base_for_stub,
                    eff_rates_for_stub,
                    input.convention,
                    input.rounding_mode,
                    effective_anchor_opt,
                    &anchor_schedule.borrow(),
                    mob_ppy,
                    whole_period_share,
                    None,
                    Some(note),
                )?;
                if let Some(cap) = whole_month_cap {
                    acc = acc.min(cap);
                }
                let has_anchor_in_span = matches!(
                    input.convention,
                    DayCountConvention::Thirty360
                        | DayCountConvention::Thirty360Us
                        | DayCountConvention::ActualActualIcma
                ) && {
                    let sched = anchor_schedule.borrow();
                    let start_anc = sched
                        .iter()
                        .rev()
                        .find(|(ad, _)| *ad <= from_d)
                        .map(|(_, a)| *a)
                        .or(effective_anchor_opt);
                    sched
                        .iter()
                        .any(|&(ad, a)| ad > from_d && ad <= to_d && Some(a) != start_anc)
                };
                let rate_changed_on_to = mob_period_by_days
                    && rate_overrides_m.iter().any(|&(rd, _)| rd == to_d);
                let has_temp_across_to = rate_timeline
                    .temporary
                    .iter()
                    .any(|&(te, tu, _, _)| te <= to_d && to_d < tu);
                let non_by_days_rate_flip = !mob_period_by_days
                    && rate_timeline.contract_rate_at(from_d).0
                        != rate_timeline.contract_rate_at(to_d).0;
                if has_mid_split || has_anchor_in_span || rate_changed_on_to {
                    if let Some(out) = split_out {
                        let last_split_d = if !rate_changed_on_to
                            && !has_temp_across_to
                            && !non_by_days_rate_flip
                            && !has_anchor_in_span
                        {
                            eff_rates_for_stub
                                .iter()
                                .map(|&(rd, _)| rd)
                                .filter(|&d| d > from_d && d < to_d)
                                .max()
                        } else {
                            None
                        };
                        if let Some(lsd) = last_split_d {
                            let (mut pre_acc, _) = mob_accrue_across_rates_and_anchors(
                                prin_at_to,
                                from_d,
                                lsd,
                                eff_base_for_stub,
                                eff_rates_for_stub,
                                input.convention,
                                input.rounding_mode,
                                effective_anchor_opt,
                                &anchor_schedule.borrow(),
                                mob_ppy,
                                whole_period_share,
                                None,
                                None,
                            )?;
                            if let Some(cap) = whole_month_cap {
                                pre_acc = pre_acc.min(cap);
                            }
                            *out = Some((lsd, pre_acc, None));
                        } else {
                            *out = Some((to_d, acc, None));
                        }
                    }
                }
                if let Some(lines) = lines_opt {
                    lines.push(AccrualStretchLine {
                        from_date: from_d.to_iso(),
                        to_date: to_d.to_iso(),
                        days: days_across_anchors(from_d, to_d, input.convention, effective_anchor_opt, &anchor_schedule.borrow()),
                        principal_cents: prin_at_to,
                        annual_rate_bps: (start_rate_m + 50) / 100,
                        annual_rate_pct: Some((start_rate_m as f64) / 10_000.0),
                        convention: input.convention,
                        interest_cents: acc,
                        note: Some(note.to_string()),
                    });
                }
                return Ok(acc);
            }
            let delta_sum: i64 = mid_mods.iter().map(|&(_, a)| a).sum();
            let mut seg_prin = (prin_at_to - delta_sum).max(0);
            // #204 #6: Do not include `prin_at_to` (zero days accrued at `to_d`) in `max_seg_prin`.
            let mut max_seg_prin = seg_prin;
            if active_open_split.is_some() {
                if let Some(po) = opening_parsed.as_ref() {
                    if let Some(sp) = po.op.scheduled_principal_cents {
                        max_seg_prin = max_seg_prin.max(sp);
                    }
                    if let Some(sp) = po.op.current_period_stub_principal_cents {
                        max_seg_prin = max_seg_prin.max(sp);
                    }
                }
            }
            let (mut seg_cur, mut total_stub) = match active_open_split {
                Some((sd, pre_int)) => (sd, pre_int),
                None => (from_d, 0i64),
            };
            let mut tail_start_d = seg_cur;
            let mut pre_tail_total = total_stub;
            let mut lines_mut = lines_opt;
            for (md, amt) in mid_mods {
                if md > seg_cur && seg_prin > 0 {
                    let (acc, _) = mob_accrue_across_rates_and_anchors(
                        seg_prin,
                        seg_cur,
                        md,
                        eff_base_for_stub,
                        eff_rates_for_stub,
                        input.convention,
                        input.rounding_mode,
                        effective_anchor_opt,
                        &anchor_schedule.borrow(),
                        ppy_u32,
                        whole_period_share,
                        lines_mut.as_deref_mut(),
                        Some(note),
                    )?;
                    total_stub = checked_add_i64(total_stub, acc, "mobPartialStubCents")?;
                }
                seg_cur = md;
                seg_prin = checked_add_i64(seg_prin, amt, "mobPartialSegPrinCents")?.max(0);
                if md < to_d && seg_prin > max_seg_prin {
                    max_seg_prin = seg_prin;
                }
                tail_start_d = seg_cur;
                pre_tail_total = total_stub;
            }
            if to_d > seg_cur && seg_prin > 0 {
                tail_start_d = seg_cur;
                pre_tail_total = total_stub;
                let (acc, _) = mob_accrue_across_rates_and_anchors(
                    seg_prin,
                    seg_cur,
                    to_d,
                    eff_base_for_stub,
                    eff_rates_for_stub,
                    input.convention,
                    input.rounding_mode,
                    effective_anchor_opt,
                    &anchor_schedule.borrow(),
                    ppy_u32,
                    whole_period_share,
                    lines_mut,
                    Some(note),
                )?;
                total_stub = checked_add_i64(total_stub, acc, "mobPartialStubCents")?;
            }
            if !mob_period_by_days
                && !mob_extra_by_days_default
                && !has_mid_split
                && cap_whole_period_ppy.is_some()
            {
                let num = (max_seg_prin as i128)
                    .checked_mul(start_rate_m as i128)
                    .ok_or_else(|| "MonthlyOnBalance whole-period cap overflow".to_string())?;
                let den = (mob_ppy as i128) * 1_000_000i128;
                let max_cap = i128_to_i64_checked(
                    round_rational(num, den, input.rounding_mode),
                    "mobWholePeriodCapCents",
                )?;
                if total_stub > max_cap {
                    total_stub = max_cap;
                    pre_tail_total = pre_tail_total.min(total_stub);
                }
            }
            if let Some(out) = split_out {
                let rate_changed_on_to = mob_period_by_days
                    && rate_overrides_m.iter().any(|&(rd, _)| rd == to_d);
                let has_temp_across_to = rate_timeline
                    .temporary
                    .iter()
                    .any(|&(te, tu, _, _)| te <= to_d && to_d < tu);
                let non_by_days_rate_flip = !mob_period_by_days
                    && rate_timeline.contract_rate_at(from_d).0
                        != rate_timeline.contract_rate_at(to_d).0;
                let has_anchor_in_tail = anchor_schedule
                    .borrow()
                    .iter()
                    .any(|&(ad, _)| ad > tail_start_d && ad <= to_d);
                let has_rate_or_anchor_in_tail = rate_changed_on_to
                    || eff_rates_for_stub
                        .iter()
                        .any(|&(rd, _)| rd > tail_start_d && rd <= to_d)
                    || has_anchor_in_tail;
                let stub_prin_opt = (max_seg_prin > prin_at_to).then_some(max_seg_prin);
                if has_rate_or_anchor_in_tail {
                    let last_split_d = if !rate_changed_on_to
                        && !has_temp_across_to
                        && !non_by_days_rate_flip
                        && !has_anchor_in_tail
                    {
                        eff_rates_for_stub
                            .iter()
                            .map(|&(rd, _)| rd)
                            .filter(|&d| d > tail_start_d && d < to_d)
                            .max()
                    } else {
                        None
                    };
                    if let Some(lsd) = last_split_d {
                        let (tail_pre, _) = mob_accrue_across_rates_and_anchors(
                            seg_prin,
                            tail_start_d,
                            lsd,
                            eff_base_for_stub,
                            eff_rates_for_stub,
                            input.convention,
                            input.rounding_mode,
                            effective_anchor_opt,
                            &anchor_schedule.borrow(),
                            ppy_u32,
                            whole_period_share,
                            None,
                            None,
                        )?;
                        let pre_lsd = checked_add_i64(
                            pre_tail_total,
                            tail_pre,
                            "mobPartialStubCents",
                        )?
                        .min(total_stub);
                        *out = Some((lsd, pre_lsd, stub_prin_opt));
                    } else {
                        *out = Some((to_d, total_stub, stub_prin_opt));
                    }
                } else {
                    *out = Some((tail_start_d, pre_tail_total, stub_prin_opt));
                }
            }
            Ok(total_stub)
        };
        let compute_mob_partial_stub_with_split = |from_d: Ymd,
                                                   to_d: Ymd,
                                                   prin_at_to: i64,
                                                   mod_hist: &[(Ymd, i64, bool)],
                                                   cap_whole_period_ppy: Option<u32>,
                                                   whole_period_share: Option<(Ymd, Ymd, u32)>,
                                                   mut lines_opt: Option<&mut Vec<AccrualStretchLine>>,
                                                   note: &str,
                                                   split_out: Option<&mut Option<(Ymd, i64, Option<i64>)>>|
         -> Result<i64, String> {
            if !in_waived_month(from_d, to_d) {
                return mob_interest_by_days(
                    from_d, to_d, prin_at_to, mod_hist, cap_whole_period_ppy, whole_period_share, lines_opt, note, split_out,
                );
            }
            let mut months: Vec<(Ymd, Ymd)> = waived_skip_intervals.borrow().clone();
            months.push((to_d, to_d));
            months.sort();
            let mut total = 0i64;
            let mut cur = from_d;
            for (a, b) in months {
                let a = a.min(to_d);
                if a > cur {
                    let later: i64 = mod_hist
                        .iter()
                        .filter(|m| m.2 && m.0 > a && m.0 <= to_d)
                        .map(|m| m.1)
                        .fold(0i64, i64::saturating_add);
                    let charged = mob_interest_by_days(
                        cur,
                        a,
                        prin_at_to.saturating_sub(later).max(0),
                        mod_hist,
                        None,
                        whole_period_share,
                        lines_opt.as_deref_mut(),
                        note,
                        None,
                    )?;
                    total = checked_add_i64(total, charged, "mobPartialStubCents")?;
                }
                cur = cur.max(b);
            }
            if let Some(out) = split_out {
                if total > 0 {
                    *out = Some((to_d, total, None));
                }
            }
            Ok(total)
        };
        let compute_mob_partial_stub = |from_d: Ymd,
                                        to_d: Ymd,
                                        prin_at_to: i64,
                                        mod_hist: &[(Ymd, i64, bool)],
                                        cap_whole_period_ppy: Option<u32>,
                                        whole_period_share: Option<(Ymd, Ymd, u32)>,
                                        lines_opt: Option<&mut Vec<AccrualStretchLine>>,
                                        note: &str|
         -> Result<i64, String> {
            compute_mob_partial_stub_with_split(
                from_d, to_d, prin_at_to, mod_hist, cap_whole_period_ppy, whole_period_share, lines_opt, note, None,
            )
        };
        // Legacy fallback (#158): when handed off in mid-month without `currentPeriodSplitDate`,
        // honor the snapshot's own `accruedSinceDueDateCents` relative to today's principal.
        if opening_mob_split.is_none() {
            if let Some(po) = &opening_parsed {
                let next_due = bill_dates.get(mob_next_bill_idx).map(|&(_, d)| d);
                let is_io = is_io_bill.get(mob_next_bill_idx).copied().unwrap_or(false);
                if po.op.accrued_since_due_date_cents > 0
                    && !is_io
                    && next_due.is_some_and(|d| po.as_of < d)
                    && !in_waived_month(mob_last_assessed_date, po.as_of)
                {
                    let wps = wps_for_bill(mob_last_assessed_date, po.as_of, mob_next_bill_idx, &bills, &bill_dates, &period_anchor_days);
                    let on_todays_principal =
                        compute_mob_partial_stub(mob_last_assessed_date, po.as_of, mob_basis(dsi_principal, mob_next_bill_idx, bill_dates.len()), &[], Some(mob_period_ppy_at(mob_next_bill_idx)), wps, None, "")?;
                    dsi_unpaid_interest = checked_add_i64(
                        dsi_unpaid_interest,
                        po.op.accrued_since_due_date_cents - on_todays_principal,
                        "mobOpeningStubCents",
                    )?;
                }
            }
        }
        let assess_mob_bill = |bi: usize,
                               prin: i64,
                               unpaid_int: &mut i64,
                               at_end_int: &mut i64,
                               at_end_rel: &mut bool,
                               last_assessed: &mut Ymd,
                               mod_hist: &[(Ymd, i64, bool)],
                               b_list: &mut [ServicingBill],
                               bd_list: &[(Ymd, Ymd)],
                               pa_list: &[u8],
                               io_flags: &[bool],
                               lines: &mut Vec<AccrualStretchLine>|
         -> Result<(), String> {
            let due_d = bd_list[bi].1;
            let period_start = *last_assessed;
            let sched_period = b_list[bi].bill_no;
            let is_skipped = skipped_set.borrow().contains(&sched_period);
            let skip_rule = skip_interest_rule_by_period.borrow().get(&sched_period).copied();
            if is_skipped && skip_rule == Some(SkipInterestRule::Waived) {
                *last_assessed = due_d;
                return Ok(());
            }
            let mut assessed_mi = 0i64;
            let basis = if mob_due_date_mode {
                (prin - mob_open_billed_prin.get()).max(0)
            } else {
                prin
            };
            // #190: After a refund, bills with an earlier due date must use the balance as of `due_d`.
            let moved_later: i64 = mod_hist
                .iter()
                .filter(|m| m.0 > due_d)
                .map(|m| m.1)
                .fold(0i64, i64::saturating_add);
            let basis = basis.saturating_sub(moved_later).max(0);
            if basis > 0 && due_d > period_start {
                let (has_mid_split, rate_at_start_m, _) = mob_period_rate_plan(
                    &rate_timeline,
                    &rate_overrides_m,
                    effective_base_rate_m,
                    period_start,
                    due_d,
                    mob_period_by_days,
                    None,
                );
                let mut net_split_days: Vec<(Ymd, i64)> = Vec::new();
                for &(d, a, split) in mod_hist.iter() {
                    if split && a != 0 && d > period_start && d < due_d {
                        if let Some(ex) = net_split_days.iter_mut().find(|(ed, _)| *ed == d) {
                            ex.1 = ex.1.saturating_add(a);
                        } else {
                            net_split_days.push((d, a));
                        }
                    }
                }
                let has_split_bal = net_split_days.iter().any(|&(_, a)| a != 0);
                let anchor_for_period = pa_list
                    .get(bi)
                    .copied()
                    .unwrap_or(effective_first_anchor);
                let period_freq = period_freqs_cell.borrow().get(bi).copied().unwrap_or(active_freq_cell.get());
                let period_ppy = period_freq.periods_per_year_u32();
                let is_whole_standard_period = period_freq.is_whole_period(
                    period_start,
                    due_d,
                    anchor_for_period,
                    period_sm_pairs_cell.borrow().get(bi).copied().unwrap_or(mob_sm_cell.get()),
                );

                let has_opening_split = opening_mob_split.is_some() && period_start == opening_mob_anchor;
                // Issue #77, #107, #158 & #170: honor `periodLength` independently of `extraPrincipal`, always split on suspensions, carry mid-period handoff splits, and count partial first bills after mid-month MODIFY/FREQUENCY by days!
                let use_by_days = has_mid_split
                    || (mob_period_by_days && !is_whole_standard_period)
                    || has_split_bal
                    || has_opening_split
                    || in_waived_month(period_start, due_d)
                    || mob_forced_by_days.borrow().contains(&sched_period);
                let monthly_int = if use_by_days {
                    let past_last = last_due_cell.get().is_some_and(|last| period_start >= last);
                    let moved_today_non_split: i64 = if past_last {
                        0
                    } else {
                        mod_hist
                            .iter()
                            .filter(|m| m.0 == due_d && !m.2)
                            .map(|m| m.1)
                            .fold(0i64, i64::saturating_add)
                    };
                    let by_days_basis = basis.saturating_sub(moved_today_non_split).max(0);
                    let b_p_start = Ymd::parse(&b_list[bi].period_start).unwrap_or(period_start);
                    let wps = mob_whole_period_share_at(
                        period_start,
                        due_d,
                        b_p_start,
                        due_d,
                        period_freq,
                        anchor_for_period,
                        period_sm_pairs_cell.borrow().get(bi).copied().unwrap_or(mob_sm_cell.get()),
                        mob_forced_by_days.borrow().contains(&sched_period) || in_waived_month(period_start, due_d),
                        rate_timeline.has_suspension_in(period_start, due_d),
                    );
                    compute_mob_partial_stub(
                        period_start,
                        due_d,
                        by_days_basis,
                        mod_hist,
                        (!is_whole_standard_period && !mob_forced_by_days.borrow().contains(&sched_period))
                            .then_some(period_ppy),
                        wps,
                        Some(lines),
                        "Monthly-on-balance partial-month billing (BY_DAYS)",
                    )?
                } else {
                    // #190: Money that moved on `due_d` itself counts from that day forward.
                    let moved_today: i64 = mod_hist
                        .iter()
                        .filter(|m| m.0 == due_d)
                        .map(|m| m.1)
                        .fold(0i64, i64::saturating_add);
                    let basis = basis.saturating_sub(moved_today).max(0);
                    // Whole-period billing using rate active at `period_start` (never reaches back into prior month, #56)
                    let num = (basis as i128)
                        .checked_mul(rate_at_start_m as i128)
                        .ok_or_else(|| "MonthlyOnBalance interest overflow".to_string())?;
                    let den = (period_ppy as i128) * 1_000_000i128;
                    let mi = i128_to_i64_checked(
                        round_rational(num, den, input.rounding_mode),
                        "mobMonthlyInterestCents",
                    )?;
                    let days = period_start.days_between(due_d).max(0);
                    lines.push(AccrualStretchLine {
                        from_date: period_start.to_iso(),
                        to_date: due_d.to_iso(),
                        days,
                        principal_cents: basis,
                        annual_rate_bps: (rate_at_start_m + 50) / 100,
                        annual_rate_pct: Some((rate_at_start_m as f64) / 10_000.0),
                        convention: DayCountConvention::Thirty360,
                        interest_cents: mi,
                        note: Some("Monthly-on-balance billing".into()),
                    });
                    mi
                };
                assessed_mi = monthly_int;

                if is_skipped && skip_rule == Some(SkipInterestRule::AtEnd) {
                    *at_end_int = checked_add_i64(*at_end_int, monthly_int, "mobAtEndDeferredInt")?;
                } else {
                    *unpaid_int = checked_add_i64(*unpaid_int, monthly_int, "mobUnpaidInterestCents")?;
                }
            }
            // Issue #97 & #131: Update interest-only bill to actual period interest + waiting skip interest - taken off!
            let is_io = io_flags.get(bi).copied().unwrap_or(false);
            // Issue #178: In `DUE_DATE` mode, step this bill's unpaid scheduled principal out of the interest basis.
            if mob_due_date_mode && !is_skipped && !is_io && bi + 1 < b_list.len() {
                let unpaid_bill_fees = if input.fees_count_toward_delinquency {
                    (b_list[bi].scheduled_fees_cents - b_list[bi].paid_fees_cents).max(0)
                } else {
                    0
                };
                let open_bill_pi = (b_list[bi].remaining_due_cents - unpaid_bill_fees).max(0);
                let bill_prin_part = (open_bill_pi - assessed_mi).max(0).min(basis);
                if bill_prin_part > 0 {
                    let next_ob = checked_add_i64(
                        mob_open_billed_prin.get(),
                        bill_prin_part,
                        "mobOpenBilledPrin",
                    )?
                    .min(prin);
                    mob_open_billed_prin.set(next_ob);
                }
            }
            if let Some(own) = skipped_month_int.borrow_mut().get_mut(bi).filter(|_| is_io) {
                *own = assessed_mi;
            }
            if !is_skipped && is_io && !io_closed.borrow().contains(&sched_period) {
                let (asked, _) = io_asks(bi, b_list, io_flags);
                let b = &mut b_list[bi];
                b.opening_balance_cents = prin;
                b.closing_balance_cents = prin;
                b.scheduled_interest_cents = asked;
                b.scheduled_principal_cents = 0;
                let td = if input.fees_count_toward_delinquency {
                    checked_add_i64(asked, b.scheduled_fees_cents, "mobIoTotalDue")?
                } else {
                    asked
                };
                b.total_due_cents = td;
                b.remaining_due_cents = (td - b.total_paid_cents).max(0);
            }
            let nsc_mob = non_slice_credits_for(b_list);
            rebalance_io_bills(
                b_list,
                io_flags,
                bi,
                allow_io_pull_back,
                input.fees_count_toward_delinquency,
                fees_last_outside_io,
                &nsc_mob,
            );
            *last_assessed = due_d;
            if *at_end_int > 0 && last_due_cell.get().is_some_and(|last| due_d >= last) {
                *unpaid_int = checked_add_i64(*unpaid_int, *at_end_int, "mobUnpaidInterestCents")?;
                *at_end_int = 0;
                *at_end_rel = true;
            }
            Ok(())
        };

        let bal_mod_reopens_mob: std::cell::RefCell<Vec<(Ymd, i64)>> = std::cell::RefCell::new(Vec::new());
        let advance_mob_to = |target: Ymd,
                              prin: &mut i64,
                              unpaid_int: &mut i64,
                              at_end_int: &mut i64,
                              at_end_rel: &mut bool,
                              next_bi: &mut usize,
                              last_assessed: &mut Ymd,
                              m_idx: &mut usize,
                              mod_hist: &mut Vec<(Ymd, i64, bool)>,
                              paid_early: &mut bool,
                              b_list: &mut [ServicingBill],
                              bd_list: &[(Ymd, Ymd)],
                              pa_list: &[u8],
                              io_flags: &[bool],
                              lines: &mut Vec<AccrualStretchLine>|
         -> Result<(), String> {
            loop {
                let next_mod = if *m_idx < bal_mods_as_of_snapshot.len()
                    && bal_mods_as_of_snapshot[*m_idx].0 <= target
                {
                    Some(bal_mods_as_of_snapshot[*m_idx].0)
                } else {
                    None
                };
                let next_due = if !*paid_early
                    && *next_bi < bd_list.len()
                    && bd_list[*next_bi].1 <= target
                {
                    Some(bd_list[*next_bi].1)
                } else {
                    None
                };
                match (next_mod, next_due) {
                    (None, None) => break,
                    (Some(md), None) => {
                        let (_, amt) = bal_mods_as_of_snapshot[*m_idx];
                        *m_idx += 1;
                        let before_p = *prin;
                        let old_ob = mob_open_billed_prin.get();
                        *prin = checked_add_i64(*prin, amt, "mobPrincipalCents")?.max(0);
                        if *prin > MAX_MONETARY_CENTS {
                            return Err(format!("MonthlyOnBalance principal exceeds {}", MAX_MONETARY_CENTS));
                        }
                        let new_ob = old_ob.min(*prin);
                        mob_open_billed_prin.set(new_ob);
                        let actual_delta = *prin - before_p;
                        push_mob_basis_delta(
                            mod_hist, md, before_p, *prin, old_ob, new_ob,
                            mob_extra_by_days_default, Some(*last_assessed), 0,
                        );
                        if *paid_early && *prin > 0 {
                            // An advance after the payoff reopens the loan; the bills due since the payoff had no balance.
                            *paid_early = false;
                            while *next_bi < bd_list.len() && bd_list[*next_bi].1 <= md {
                                *last_assessed = bd_list[*next_bi].1;
                                *next_bi += 1;
                            }
                            if actual_delta > 0 {
                                bal_mod_reopens_mob.borrow_mut().push((md, actual_delta));
                            }
                        } else if before_p == 0 && actual_delta > 0 {
                            bal_mod_reopens_mob.borrow_mut().push((md, actual_delta));
                        }
                    }
                    (None, Some(_)) => {
                        let bi = *next_bi;
                        *next_bi += 1;
                        assess_mob_bill(bi, *prin, unpaid_int, at_end_int, at_end_rel, last_assessed, mod_hist, b_list, bd_list, pa_list, io_flags, lines)?;
                    }
                    (Some(md), Some(dd)) => {
                        if md < dd {
                            let (_, amt) = bal_mods_as_of_snapshot[*m_idx];
                            *m_idx += 1;
                            let before_p = *prin;
                            let old_ob = mob_open_billed_prin.get();
                            *prin = checked_add_i64(*prin, amt, "mobPrincipalCents")?.max(0);
                            if *prin > MAX_MONETARY_CENTS {
                                return Err(format!("MonthlyOnBalance principal exceeds {}", MAX_MONETARY_CENTS));
                            }
                            let new_ob = old_ob.min(*prin);
                            mob_open_billed_prin.set(new_ob);
                            let actual_delta = *prin - before_p;
                            push_mob_basis_delta(
                                mod_hist, md, before_p, *prin, old_ob, new_ob,
                                mob_extra_by_days_default, Some(*last_assessed), 0,
                            );
                            if (*paid_early || before_p == 0) && actual_delta > 0 && *prin > 0 {
                                *paid_early = false;
                                while *next_bi < bd_list.len() && bd_list[*next_bi].1 <= md {
                                    *last_assessed = bd_list[*next_bi].1;
                                    *next_bi += 1;
                                }
                                bal_mod_reopens_mob.borrow_mut().push((md, actual_delta));
                            }
                        } else {
                            let bi = *next_bi;
                            *next_bi += 1;
                            assess_mob_bill(bi, *prin, unpaid_int, at_end_int, at_end_rel, last_assessed, mod_hist, b_list, bd_list, pa_list, io_flags, lines)?;
                        }
                    }
                }
            }
            Ok(())
        };

        // Issue #50: Advance MOB bills & adjustments up to `fd` BEFORE applying forgiveness,
        // include partial-month stub on charge-off (`f_rem`), and carry full `fi` interest credit forward!
        let apply_mob_forgiveness_up_to = |cutoff: Ymd,
                                           skip_rem_on_cutoff: bool,
                                           f_idx: &mut usize,
                                           a_idx: &mut usize,
                                           prin: &mut i64,
                                           unpaid_int: &mut i64,
                                           at_end_int: &mut i64,
                                           at_end_rel: &mut bool,
                                           sa_cents: &mut i64,
                                           next_bi: &mut usize,
                                           last_assessed: &mut Ymd,
                                           m_idx: &mut usize,
                                           mod_hist: &mut Vec<(Ymd, i64, bool)>,
                                           total_forg: &mut i64,
                                           closed: &mut Option<Ymd>,
                                           paid_early: &mut bool,
                                           df_list: &mut [DatedFeeState],
                                           b_list: &mut [ServicingBill],
                                           bd_list: &[(Ymd, Ymd)],
                                           pa_list: &[u8],
                                           io_flags: &[bool],
                                           lines: &mut Vec<AccrualStretchLine>|
         -> Result<(), String> {
            while *f_idx < forgive_events.len()
                && (forgive_events[*f_idx].0 < cutoff
                    || (forgive_events[*f_idx].0 == cutoff
                        && (!skip_rem_on_cutoff || !forgive_events[*f_idx].5)))
            {
                let (fd, _, fp, fi, ff, f_rem) = forgive_events[*f_idx];
                *f_idx += 1;
                advance_mob_to(
                    fd,
                    prin,
                    unpaid_int,
                    at_end_int,
                    at_end_rel,
                    next_bi,
                    last_assessed,
                    m_idx,
                    mod_hist,
                    paid_early,
                    b_list,
                    bd_list,
                    pa_list,
                    io_flags,
                    lines,
                )?;
                apply_mob_int_adjs_up_to(fd, a_idx, prin, unpaid_int, mod_hist)?;
                if f_rem {
                    if !*paid_early && *prin > 0 && fd > *last_assessed {
                        let has_upcoming = *next_bi < bd_list.len()
                            && fd < bd_list[*next_bi].1
                            && !mob_forced_by_days.borrow().contains(&b_list[*next_bi].bill_no);
                        let wps = wps_for_bill(*last_assessed, fd, *next_bi, b_list, bd_list, pa_list);
                        let stub = compute_mob_partial_stub(
                            *last_assessed,
                            fd,
                            mob_basis(*prin, *next_bi, bd_list.len()),
                            mod_hist,
                            has_upcoming.then(|| mob_period_ppy_at(*next_bi)),
                            wps,
                            Some(lines),
                            "Monthly-on-balance partial-month charge-off accrual",
                        )?;
                        *unpaid_int = checked_add_i64(*unpaid_int, stub, "mobChargeOffStub")?;
                        *last_assessed = fd;
                    }
                    if *at_end_int > 0 {
                        *unpaid_int = checked_add_i64(*unpaid_int, *at_end_int, "mobUnpaidInterestCents")?;
                        *at_end_int = 0;
                        *at_end_rel = true;
                    }
                    let rem_fees = waive_all_open_fees(df_list, b_list, fd)?;
                    let forg_now = checked_add_i64(
                        checked_add_i64(
                            checked_add_i64(*prin, *sa_cents, "totalForgivenCents")?,
                            (*unpaid_int).max(0),
                            "totalForgivenCents",
                        )?,
                        rem_fees,
                        "totalForgivenCents",
                    )?;
                    *total_forg = checked_add_i64(*total_forg, forg_now, "totalForgivenCents")?;
                    *prin = 0;
                    *sa_cents = 0;
                    *unpaid_int = 0;
                    mob_open_billed_prin.set(0);
                    *paid_early = true;
                    if closed.is_none() {
                        *closed = Some(fd);
                    }
                } else {
                    let df_p = fp.min(*prin);
                    let before_p = *prin;
                    let old_ob = mob_open_billed_prin.get();
                    *prin -= df_p;
                    let new_ob = old_ob.min(*prin);
                    mob_open_billed_prin.set(new_ob);
                    push_mob_basis_delta(
                        mod_hist, fd, before_p, *prin, old_ob, new_ob,
                        mob_extra_by_days_default, Some(*last_assessed), 0,
                    );
                    let df_i = fi;
                    *unpaid_int = checked_sub_i64(*unpaid_int, df_i, "mobUnpaidInterestCents")?;
                    io_take_off(fd, df_i, true, b_list, bd_list);
                    let actual_ff = consume_dated_fees_up_to(df_list, fd, ff);
                    *total_forg = checked_add_i64(*total_forg, df_p + df_i + actual_ff, "totalForgivenCents")?;
                }
            }
            Ok(())
        };

        // Chronological ADD_TO_PRINCIPAL & SET_ASIDE helper for MOB (#96)
        let apply_mob_cap_and_set_aside_up_to = |cutoff: Ymd,
                                                 strict_before: bool,
                                                 c_idx: &mut usize,
                                                 s_idx: &mut usize,
                                                 a_idx: &mut usize,
                                                 prin: &mut i64,
                                                 unpaid_int: &mut i64,
                                                 at_end_int: &mut i64,
                                                 at_end_rel: &mut bool,
                                                 sa_cents: &mut i64,
                                                 tot_cap_prin: &mut i64,
                                                 tot_sa_prin: &mut i64,
                                                 tot_sa_int: &mut i64,
                                                 next_bi: &mut usize,
                                                 last_assessed: &mut Ymd,
                                                 m_idx: &mut usize,
                                                 mod_hist: &mut Vec<(Ymd, i64, bool)>,
                                                 paid_early: &mut bool,
                                                 df_list: &mut [DatedFeeState],
                                                 b_list: &mut [ServicingBill],
                                                 bd_list: &[(Ymd, Ymd)],
                                                 pa_list: &[u8],
                                                 io_flags: &[bool],
                                                 lines: &mut Vec<AccrualStretchLine>|
         -> Result<(), String> {
            loop {
                let next_c = if *c_idx < add_to_principal_events.len()
                    && (if strict_before {
                        add_to_principal_events[*c_idx].eff < cutoff
                    } else {
                        add_to_principal_events[*c_idx].eff <= cutoff
                    })
                {
                    Some(add_to_principal_events[*c_idx].eff)
                } else {
                    None
                };
                let next_s = if *s_idx < set_aside_events.len()
                    && (if strict_before {
                        set_aside_events[*s_idx].eff < cutoff
                    } else {
                        set_aside_events[*s_idx].eff <= cutoff
                    })
                {
                    Some(set_aside_events[*s_idx].eff)
                } else {
                    None
                };
                match (next_c, next_s) {
                    (None, None) => break,
                    (Some(cd), s_opt) if s_opt.is_none_or(|sd| cd <= sd) => {
                        let ev = add_to_principal_events[*c_idx].clone();
                        *c_idx += 1;
                        advance_mob_to(
                            cd, prin, unpaid_int, at_end_int, at_end_rel, next_bi, last_assessed,
                            m_idx, mod_hist, paid_early, b_list, bd_list, pa_list, io_flags, lines,
                        )?;
                        apply_mob_int_adjs_up_to(cd, a_idx, prin, unpaid_int, mod_hist)?;
                        let mut added_p = 0i64;
                        if let Some(amt) = ev.interest {
                            let avail = (*unpaid_int).max(0);
                            let cap_i = match amt {
                                AddToPrincipalAmount::All => avail,
                                AddToPrincipalAmount::Cents(c) => c.min(avail),
                            };
                            if cap_i > 0 {
                                *unpaid_int -= cap_i;
                                added_p = checked_add_i64(added_p, cap_i, "mobCapInterest")?;
                                // Issue #114: Lower past-due bills' remaining interest FIFO (matches AMORTIZED).
                                let taken_cap = reduce_past_due_bill_interest_fifo(
                                    b_list,
                                    bd_list,
                                    cd,
                                    cap_i,
                                    true,
                                    None,
                                    &mut io_taken_off.borrow_mut(),
                                );
                                io_take_off(cd, cap_i - taken_cap, false, b_list, bd_list);
                            }
                        }
                        if let Some(f_amt) = ev.fees {
                            let max_f = match f_amt {
                                AddToPrincipalAmount::All => i64::MAX,
                                AddToPrincipalAmount::Cents(c) => c,
                            };
                            let take_f = consume_dated_fees_up_to(df_list, cd, max_f);
                            added_p = checked_add_i64(added_p, take_f, "mobCapFees")?;
                        }
                        if added_p > 0 {
                            let before_p = *prin;
                            let old_ob = mob_open_billed_prin.get();
                            *prin = checked_add_i64(*prin, added_p, "mobPrincipalCents")?;
                            *tot_cap_prin = checked_add_i64(*tot_cap_prin, added_p, "totalCapitalizedPrincipal")?;
                            // Issue #114: ADD_TO_PRINCIPAL always takes effect on its exact effective date.
                            push_mob_basis_delta(mod_hist, cd, before_p, *prin, old_ob, old_ob, true, None, 0);
                        }
                    }
                    (_, Some(sd)) => {
                        let ev = set_aside_events[*s_idx].clone();
                        *s_idx += 1;
                        advance_mob_to(
                            sd, prin, unpaid_int, at_end_int, at_end_rel, next_bi, last_assessed,
                            m_idx, mod_hist, paid_early, b_list, bd_list, pa_list, io_flags, lines,
                        )?;
                        apply_mob_int_adjs_up_to(sd, a_idx, prin, unpaid_int, mod_hist)?;
                        let sa_p = ev.principal_cents.min(*prin);
                        if sa_p > 0 {
                            let before_p = *prin;
                            let old_ob = mob_open_billed_prin.get();
                            *prin -= sa_p;
                            let new_ob = old_ob.min(*prin);
                            mob_open_billed_prin.set(new_ob);
                            *sa_cents = checked_add_i64(*sa_cents, sa_p, "setAsideCents")?;
                            *tot_sa_prin = checked_add_i64(*tot_sa_prin, sa_p, "totalSetAsideFromPrin")?;
                            // Issue #114: SET_ASIDE always takes effect on its exact effective date.
                            push_mob_basis_delta(mod_hist, sd, before_p, *prin, old_ob, new_ob, true, None, 0);
                        }
                        let sa_i = ev.interest_cents.min((*unpaid_int).max(0));
                        if sa_i > 0 {
                            *unpaid_int -= sa_i;
                            *sa_cents = checked_add_i64(*sa_cents, sa_i, "setAsideCents")?;
                            *tot_sa_int = checked_add_i64(*tot_sa_int, sa_i, "totalSetAsideFromInt")?;
                            // #132 Choice 2 & #131: Lower missed bills' unpaid interest FIFO (all bill types) and track IO remainder.
                            let taken_sa = reduce_past_due_bill_interest_fifo(
                                b_list,
                                bd_list,
                                sd,
                                sa_i,
                                true,
                                Some((onboarding_unpaid_count, io_end.get())),
                                &mut io_taken_off.borrow_mut(),
                            );
                            io_take_off(sd, sa_i - taken_sa, false, b_list, bd_list);
                        }
                    }
                    (Some(_), None) => unreachable!(),
                }
            }
            Ok(())
        };

        let mob_lifecycle_dates = collect_lifecycle_dates(
            snapshot,
            forgive_events.iter().map(|&(d, ..)| d),
            &parsed_int_adjs,
            !forgive_events.is_empty(),
            false,
            &dated_fees,
            add_to_principal_events
                .iter()
                .map(|e| e.eff)
                .chain(set_aside_events.iter().map(|e| e.eff))
                .chain(re_age_events.iter().map(|&(d, ..)| d))
                .chain(live_recalc_batches.iter().filter(|b| b.ev_date <= snapshot).map(|b| b.ev_date))
                .chain(modify_events.iter().map(|e| e.eff))
                .chain(frequency_events.iter().map(|e| e.eff)),
        );
        let mut mob_lc_idx = 0usize;
        let mut mob_rf_lc_idx = 0usize;

        // #157: Non-mutating credit-closure check for MONTHLY_ON_BALANCE.
        #[allow(clippy::too_many_arguments)]
        let try_close_mob_by_credit_on = |cd: Ymd,
                                          prin: &mut i64,
                                          unpaid_int: &mut i64,
                                          at_end_int: &mut i64,
                                          at_end_rel: &mut bool,
                                          sa_cents: &mut i64,
                                          next_bi: &mut usize,
                                          last_assessed: &mut Ymd,
                                          m_idx: &mut usize,
                                          a_idx: &mut usize,
                                          mod_hist: &mut Vec<(Ymd, i64, bool)>,
                                          paid_early: &mut bool,
                                          unused_cr: &mut i64,
                                          po_date: &mut Option<Ymd>,
                                          b_list: &mut [ServicingBill],
                                          bd_list: &[(Ymd, Ymd)],
                                          pa_list: &[u8],
                                          io_flags: &[bool],
                                          df_list: &[DatedFeeState],
                                          lines: &mut Vec<AccrualStretchLine>,
                                          warn_list: &mut Vec<ServicingWarning>|
         -> Result<bool, String> {
            if *paid_early || po_date.is_some() {
                return Ok(false);
            }
            let has_neg_adj_le = parsed_int_adjs[*a_idx..]
                .iter()
                .any(|&(d, _, adj)| d <= cd && adj.amount_cents < 0);
            if !has_neg_adj_le && *unpaid_int >= 0 {
                return Ok(false);
            }
            if sum_unpaid_fees_at(cd, b_list, bd_list, df_list)? > 0 {
                return Ok(false);
            }
            let mut p_tmp = *prin;
            let mut ui_tmp = *unpaid_int;
            let mut ae_tmp = *at_end_int;
            let mut aer_tmp = *at_end_rel;
            let mut nbi_tmp = *next_bi;
            let mut la_tmp = *last_assessed;
            let mut bm_tmp = *m_idx;
            let mut mh_tmp = mod_hist.clone();
            let mut pe_tmp = *paid_early;
            let mut ia_tmp = *a_idx;
            let mut b_tmp = b_list.to_vec();
            let mut lines_tmp = Vec::new();
            let saved_smi = skipped_month_int.borrow().clone();
            let saved_ob_tmp = mob_open_billed_prin.get();
            advance_mob_to(
                cd, &mut p_tmp, &mut ui_tmp, &mut ae_tmp, &mut aer_tmp, &mut nbi_tmp,
                &mut la_tmp, &mut bm_tmp, &mut mh_tmp, &mut pe_tmp, &mut b_tmp,
                bd_list, pa_list, io_flags, &mut lines_tmp,
            )?;
            *skipped_month_int.borrow_mut() = saved_smi;
            let adj_res = apply_mob_int_adjs_up_to(cd, &mut ia_tmp, &mut p_tmp, &mut ui_tmp, &mut mh_tmp);
            if let Err(e) = adj_res {
                mob_open_billed_prin.set(saved_ob_tmp);
                return Err(e);
            }
            let stub_preview = if !pe_tmp && p_tmp > 0 && cd > la_tmp {
                let has_up = nbi_tmp < bd_list.len()
                    && cd < bd_list[nbi_tmp].1
                    && !mob_forced_by_days.borrow().contains(&b_list[nbi_tmp].bill_no);
                let wps = wps_for_bill(la_tmp, cd, nbi_tmp, &b_tmp, bd_list, pa_list);
                compute_mob_partial_stub(la_tmp, cd, mob_basis(p_tmp, nbi_tmp, bd_list.len()), &mh_tmp, has_up.then(|| mob_period_ppy_at(nbi_tmp)), wps, None, "")
            } else {
                Ok(0)
            };
            mob_open_billed_prin.set(saved_ob_tmp);
            let stub_preview = stub_preview?;
            let net_total_tmp = (p_tmp as i128)
                + (*sa_cents as i128)
                + (ui_tmp as i128)
                + (ae_tmp as i128)
                + (stub_preview as i128);
            if net_total_tmp > 0 {
                return Ok(false);
            }
            advance_mob_to(
                cd, prin, unpaid_int, at_end_int, at_end_rel, next_bi, last_assessed,
                m_idx, mod_hist, paid_early, b_list, bd_list, pa_list, io_flags, lines,
            )?;
            apply_mob_int_adjs_up_to(cd, a_idx, prin, unpaid_int, mod_hist)?;
            if !*paid_early && *prin > 0 && cd > *last_assessed {
                let has_up = *next_bi < bd_list.len()
                    && cd < bd_list[*next_bi].1
                    && !mob_forced_by_days.borrow().contains(&b_list[*next_bi].bill_no);
                let wps = wps_for_bill(*last_assessed, cd, *next_bi, b_list, bd_list, pa_list);
                let stub = compute_mob_partial_stub(
                    *last_assessed, cd, mob_basis(*prin, *next_bi, bd_list.len()), mod_hist, has_up.then(|| mob_period_ppy_at(*next_bi)), wps, Some(lines),
                    "Monthly-on-balance partial-month credit-payoff accrual",
                )?;
                *unpaid_int = checked_add_i64(*unpaid_int, stub, "mobCreditCloseStub")?;
                *last_assessed = cd;
            }
            if *at_end_int > 0 {
                *unpaid_int = checked_add_i64(*unpaid_int, *at_end_int, "mobCreditCloseAtEnd")?;
                *at_end_int = 0;
                *at_end_rel = true;
            }
            let prin_and_sa = checked_add_i64(*prin, *sa_cents, "mobCreditClosePrinSa")?;
            let raw_cr = (-*unpaid_int).max(0);
            let applied_cr = raw_cr.min(prin_and_sa);
            emit_credit_exceeds_balance_warning(warn_list, None, cd, raw_cr, prin_and_sa, applied_cr);
            if applied_cr > 0 {
                *unused_cr = checked_add_i64(*unused_cr, applied_cr, "unusedInterestCreditCents")?;
            }
            *prin = 0;
            mob_open_billed_prin.set(0);
            *sa_cents = 0;
            *unpaid_int = 0;
            *paid_early = true;
            *po_date = Some(cd);
            drop_bill_fees_after_payoff(b_list, bd_list, cd, input.fees_count_toward_delinquency);
            mark_due_bills_paid_through(b_list, bd_list, cd);
            Ok(true)
        };

        // #161 Q1: When `interestAdjustmentCreditToPrincipal: true`, commit a negative interestAdjustment
        // on its effectiveDate `d` whenever it spills onto principal (even if the loan stays open or has unpaid fees),
        // so subsequent MOB billing / BY_DAYS accrual runs on the lowered principal and handoff continuity holds.
        #[allow(clippy::too_many_arguments)]
        let apply_mob_principal_spilling_int_adjs_on = |d: Ymd,
                                                        prin: &mut i64,
                                                        unpaid_int: &mut i64,
                                                        at_end_int: &mut i64,
                                                        at_end_rel: &mut bool,
                                                        next_bi: &mut usize,
                                                        last_assessed: &mut Ymd,
                                                        m_idx: &mut usize,
                                                        a_idx: &mut usize,
                                                        mod_hist: &mut Vec<(Ymd, i64, bool)>,
                                                        paid_early: &mut bool,
                                                        po_date: &Option<Ymd>,
                                                        b_list: &mut [ServicingBill],
                                                        bd_list: &[(Ymd, Ymd)],
                                                        pa_list: &[u8],
                                                        io_flags: &[bool],
                                                        lines: &mut Vec<AccrualStretchLine>|
         -> Result<(), String> {
            if !input.interest_adjustment_credit_to_principal || *paid_early || po_date.is_some() {
                return Ok(());
            }
            let has_neg_adj_le = parsed_int_adjs[*a_idx..]
                .iter()
                .any(|&(ad, _, adj)| ad <= d && adj.amount_cents < 0);
            if !has_neg_adj_le {
                return Ok(());
            }
            let mut p_tmp = *prin;
            let mut ui_tmp = *unpaid_int;
            let mut ae_tmp = *at_end_int;
            let mut aer_tmp = *at_end_rel;
            let mut nbi_tmp = *next_bi;
            let mut la_tmp = *last_assessed;
            let mut bm_tmp = *m_idx;
            let mut mh_tmp = mod_hist.clone();
            let mut pe_tmp = *paid_early;
            let mut ia_tmp = *a_idx;
            let mut b_tmp = b_list.to_vec();
            let mut lines_tmp = Vec::new();
            let saved_smi = skipped_month_int.borrow().clone();
            advance_mob_to(
                d, &mut p_tmp, &mut ui_tmp, &mut ae_tmp, &mut aer_tmp, &mut nbi_tmp,
                &mut la_tmp, &mut bm_tmp, &mut mh_tmp, &mut pe_tmp, &mut b_tmp,
                bd_list, pa_list, io_flags, &mut lines_tmp,
            )?;
            *skipped_month_int.borrow_mut() = saved_smi;
            let before_probe_p = p_tmp;
            apply_mob_int_adjs_up_to(d, &mut ia_tmp, &mut p_tmp, &mut ui_tmp, &mut mh_tmp)?;
            if p_tmp >= before_probe_p {
                return Ok(());
            }
            advance_mob_to(
                d, prin, unpaid_int, at_end_int, at_end_rel, next_bi, last_assessed,
                m_idx, mod_hist, paid_early, b_list, bd_list, pa_list, io_flags, lines,
            )?;
            apply_mob_int_adjs_up_to(d, a_idx, prin, unpaid_int, mod_hist)?;
            Ok(())
        };

        // Single-source-of-truth MOB lifecycle day step (shared by pre- and post-deposit loops).
        macro_rules! run_mob_lifecycle_day {
            ($d:expr) => {{
                let d: Ymd = $d;
                apply_mob_forgiveness_up_to(
                    d, false, &mut mob_forgive_idx, &mut mob_int_adj_idx, &mut dsi_principal,
                    &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int, &mut mob_at_end_released,
                    &mut set_aside_cents, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                    &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut total_forgiven_cents,
                    &mut paid_off_date, &mut mob_paid_off_early, &mut dated_fees, &mut bills,
                    &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                )?;
                apply_mob_cap_and_set_aside_up_to(
                    d, false, &mut mob_cap_idx, &mut mob_sa_idx, &mut mob_int_adj_idx, &mut dsi_principal,
                    &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int, &mut mob_at_end_released,
                    &mut set_aside_cents, &mut total_capitalized_principal_cents,
                    &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents,
                    &mut mob_next_bill_idx, &mut mob_last_assessed_date, &mut dsi_bal_mod_idx,
                    &mut mob_bal_mod_history, &mut mob_paid_off_early, &mut dated_fees, &mut bills,
                    &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                )?;
                apply_re_age_up_to(
                    d, &mut re_age_idx, &mut bills, &mut bill_dates, &mut deferred_carried_after,
                    &mut next_bill_carried_after, &mut at_end_carried_after,
                    &mut period_anchor_days, &mut is_io_bill, &mut warnings, post_last_bill_anchor, active_sm_pair,
                )?;
                let mob_pre_ctx = LiveRecalcContext {
                    real_principal: dsi_principal,
                    interest_to: Some((mob_last_assessed_date, dsi_unpaid_interest, mob_at_end_deferred_int)),
                    bal_mods_applied: dsi_bal_mod_idx,
                    cur_set_aside: set_aside_cents,
                    future_unpaid_dated_fees: 0,
                    future_opening_int: 0,
                    future_int_credit: 0,
                    dsi_carry: None,
                };
                if live_recalc_idx < live_recalc_batches.len()
                    && live_recalc_batches[live_recalc_idx].ev_date <= d
                {
                    let pre_bm = dsi_bal_mod_idx;
                    let pre_ia = mob_int_adj_idx;
                    let pre_ni = mob_next_bill_idx;
                    advance_mob_to(
                        d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                        &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                        &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early,
                        &mut bills, &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                    )?;
                    apply_mob_int_adjs_up_to(d, &mut mob_int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_bal_mod_history)?;
                    let use_ctx = if dsi_bal_mod_idx == pre_bm && mob_int_adj_idx == pre_ia && mob_next_bill_idx == pre_ni {
                        mob_pre_ctx
                    } else {
                        LiveRecalcContext {
                            real_principal: dsi_principal,
                            interest_to: Some((mob_last_assessed_date, dsi_unpaid_interest, mob_at_end_deferred_int)),
                            bal_mods_applied: dsi_bal_mod_idx,
                            cur_set_aside: set_aside_cents,
                            future_unpaid_dated_fees: 0,
                            future_opening_int: 0,
                            future_int_credit: 0,
                            dsi_carry: None,
                        }
                    };
                    *principal_moves.borrow_mut() = mob_bal_mod_history
                        .iter()
                        .filter(|m| m.2)
                        .map(|m| (m.0, m.1))
                        .collect();
                    apply_live_recalc_up_to(
                        d, false, &mut live_recalc_idx, &mut live_recalc_occurred, &mut active_regular_pmt,
                        use_ctx, &mut bills, &bill_dates, &mut deferred_carried_after,
                        &mut next_bill_carried_after, &mut at_end_carried_after,
                        &period_anchor_days, &is_io_bill,
                    )?;
                } else {
                    *principal_moves.borrow_mut() = mob_bal_mod_history
                        .iter()
                        .filter(|m| m.2)
                        .map(|m| (m.0, m.1))
                        .collect();
                    apply_live_recalc_up_to(
                        d, false, &mut live_recalc_idx, &mut live_recalc_occurred, &mut active_regular_pmt,
                        mob_pre_ctx, &mut bills, &bill_dates, &mut deferred_carried_after,
                        &mut next_bill_carried_after, &mut at_end_carried_after,
                        &period_anchor_days, &is_io_bill,
                    )?;
                }
                if modify_idx < modify_events.len() && modify_events[modify_idx].eff <= d {
                    advance_mob_to(
                        d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                        &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                        &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early,
                        &mut bills, &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                    )?;
                    apply_mob_int_adjs_up_to(d, &mut mob_int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_bal_mod_history)?;
                    if !modify_settled_cell.borrow()[modify_idx] && d > mob_last_assessed_date && dsi_principal > 0 {
                        let wps = wps_for_bill(mob_last_assessed_date, d, mob_next_bill_idx, &bills, &bill_dates, &period_anchor_days);
                        let pre_stub = compute_mob_partial_stub(
                            mob_last_assessed_date,
                            d,
                            mob_basis(dsi_principal, mob_next_bill_idx, bill_dates.len()),
                            &mob_bal_mod_history,
                            None,
                            wps,
                            Some(&mut accrual_lines),
                            "Monthly-on-balance pre-modify stub",
                        )?;
                        dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, pre_stub, "mobPreModifyStub")?;
                        mob_last_assessed_date = d;
                    }
                    interest_charged_to.set(mob_last_assessed_date);
                    if let Some(agreed) = modify_events.get(modify_idx).map(|e| e.eff).filter(|&e| e <= d) {
                        let (_, moved_p, _) = release_payments_on_replaced_bills(
                            agreed,
                            dsi_principal,
                            None,
                            None,
                            &bills,
                            &bill_dates,
                            &mut deposit_traces,
                            &mut bill_gap_credits.borrow_mut(),
                        )?;
                        if moved_p > 0 {
                            dsi_principal = (dsi_principal - moved_p).max(0);
                            mob_bal_mod_history.push((agreed, -moved_p, false));
                        }
                    }
                    if apply_modify_up_to(
                        d, false, &mut modify_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                        Some(&mut mob_at_end_deferred_int), None,
                        &mut set_aside_cents, &mut total_forgiven_cents, &mut total_capitalized_principal_cents,
                        &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents,
                        &mut active_regular_pmt, &mut bills, &mut bill_dates, &mut deferred_carried_after,
                        &mut next_bill_carried_after, &mut at_end_carried_after,
                        &mut period_anchor_days, &mut is_io_bill, &mut modifications_records,
                        &mut post_last_bill_anchor, &mut active_sm_pair,
                    )? {
                        sm_pair_cell.set(active_sm_pair);
                        mob_last_assessed_date = mob_last_assessed_date.max(d);
                        mob_next_bill_idx = bill_dates.iter().take_while(|&&(_, bd)| bd <= mob_last_assessed_date).count();
                        // #190: Until a refund the old due dates were used; mark the running bill BY_DAYS.
                        if mob_last_assessed_date > d && (mob_next_bill_idx == 0 || bill_dates[mob_next_bill_idx - 1].1 != mob_last_assessed_date) {
                            if let Some(running) = bills.get(mob_next_bill_idx) {
                                mob_forced_by_days.borrow_mut().insert(running.bill_no);
                            }
                        }
                        mob_sm_cell.set(active_sm_pair);
                        if mob_due_date_mode {
                            let new_ob = bills
                                .iter()
                                .zip(bill_dates.iter())
                                .filter(|(b, &(_, bd))| bd <= d && b.remaining_due_cents > 0)
                                .map(|(b, _)| (b.scheduled_principal_cents - b.paid_principal_cents).max(0))
                                .fold(0i64, i64::saturating_add)
                                .min(dsi_principal);
                            mob_open_billed_prin.set(new_ob);
                        }
                    }
                }
                if frequency_idx < frequency_events.len() && frequency_events[frequency_idx].eff <= d {
                    advance_mob_to(
                        d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                        &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                        &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early,
                        &mut bills, &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                    )?;
                    apply_mob_int_adjs_up_to(d, &mut mob_int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_bal_mod_history)?;
                    interest_charged_to.set(mob_last_assessed_date);
                    if let Some(agreed) = frequency_events.get(frequency_idx).map(|e| e.eff).filter(|&e| e <= d) {
                        let (_, moved_p, _) = release_payments_on_replaced_bills(
                            agreed,
                            dsi_principal,
                            None,
                            None,
                            &bills,
                            &bill_dates,
                            &mut deposit_traces,
                            &mut bill_gap_credits.borrow_mut(),
                        )?;
                        if moved_p > 0 {
                            dsi_principal = (dsi_principal - moved_p).max(0);
                            mob_bal_mod_history.push((agreed, -moved_p, false));
                        }
                    }
                    if apply_frequency_up_to(
                        d, false, &mut frequency_idx, dsi_principal, &mut dsi_unpaid_interest, None, set_aside_cents,
                        None,
                        &mut active_regular_pmt, &mut bills, &mut bill_dates, &mut deferred_carried_after,
                        &mut next_bill_carried_after, &mut at_end_carried_after,
                        &mut period_anchor_days, &mut is_io_bill,
                        &mut post_last_bill_anchor, &mut active_sm_pair,
                    )? {
                        sm_pair_cell.set(active_sm_pair);
                        // Issue #170: keep `mob_last_assessed_date` at prior period start so pre-switch days are never lost.
                        // Issue #185: skip past any already-charged due date so the month is never charged twice.
                        // Issue #192: if pre-switch days sat inside a superseded `WAIVED` month, advance to `d`.
                        if waived_skip_intervals
                            .borrow()
                            .iter()
                            .any(|&(a, b)| a <= mob_last_assessed_date && b >= d)
                        {
                            mob_last_assessed_date = mob_last_assessed_date.max(d);
                            interest_charged_to.set(mob_last_assessed_date);
                        }
                        mob_next_bill_idx = bill_dates.iter().take_while(|&&(_, bd)| bd <= mob_last_assessed_date.max(d)).count();
                        // #190: Until a refund the old due dates were used; mark the running bill BY_DAYS.
                        if mob_last_assessed_date > d && (mob_next_bill_idx == 0 || bill_dates[mob_next_bill_idx - 1].1 != mob_last_assessed_date) {
                            if let Some(running) = bills.get(mob_next_bill_idx) {
                                mob_forced_by_days.borrow_mut().insert(running.bill_no);
                            }
                        }
                        mob_sm_cell.set(active_sm_pair);
                    }
                }
                let closed_by_cr = try_close_mob_by_credit_on(
                    d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                    &mut mob_at_end_released, &mut set_aside_cents, &mut mob_next_bill_idx,
                    &mut mob_last_assessed_date, &mut dsi_bal_mod_idx, &mut mob_int_adj_idx,
                    &mut mob_bal_mod_history, &mut mob_paid_off_early, &mut unused_interest_credit_cents,
                    &mut paid_off_date, &mut bills, &bill_dates, &period_anchor_days, &is_io_bill,
                    &dated_fees, &mut accrual_lines, &mut warnings,
                )?;
                if !closed_by_cr {
                    apply_mob_principal_spilling_int_adjs_on(
                        d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                        &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                        &mut dsi_bal_mod_idx, &mut mob_int_adj_idx, &mut mob_bal_mod_history,
                        &mut mob_paid_off_early, &paid_off_date, &mut bills, &bill_dates,
                        &period_anchor_days, &is_io_bill, &mut accrual_lines,
                    )?;
                }
            }};
        }

        let mut dep_queue = init_dep_queue();
        loop {
            let pick_idx = dep_queue
                .len()
                .checked_sub(1)
                .filter(|&i| !on_due_date_mode || dep_queue[i].exec_date <= snapshot);
            let wake_only = pick_idx.is_none();
            let (eff_val, peek_is_adhoc, peek_id) = if let Some(pi) = pick_idx {
                (
                    dep_queue[pi].exec_date,
                    dep_queue[pi].dep.is_adhoc_refund,
                    dep_queue[pi].dep.id.as_str(),
                )
            } else if on_due_date_mode
                && dep_queue.iter().any(|q| q.was_held)
                && forward_refunds
                    .iter()
                    .enumerate()
                    .any(|(i, rf)| !processed_fwd_refund[i] && rf.eff <= snapshot)
            {
                (snapshot, false, "")
            } else {
                break;
            };
            let eff = &eff_val;
            let mut queue_changed = false;
            // #147 & #183: Execute any MOB forward-dated cash refunds / ad-hoc refunds due before this deposit (or linked/matching same-day).
            loop {
                let next_i = (0..forward_refunds.len()).find(|&i| {
                    if processed_fwd_refund[i] {
                        return false;
                    }
                    let rf = &forward_refunds[i];
                    if wake_only {
                        rf.eff <= snapshot
                    } else if peek_is_adhoc {
                        rf.eff < *eff || rf.adhoc_dep.is_some_and(|ad| ad.id == peek_id)
                    } else {
                        rf.eff < *eff
                            || (rf.eff == *eff
                                && rf.linked_dep_id.as_deref().is_some_and(|lid| {
                                    deposit_traces
                                        .iter()
                                        .any(|t| t.deposit_id == lid && t.applied_as_of_snapshot)
                                }))
                    }
                });
                let Some(ri) = next_i else { break; };
                processed_fwd_refund[ri] = true;
                let rf_ev = &forward_refunds[ri];
                if try_refund_held_deposit(
                    rf_ev,
                    &mut dep_queue,
                    &mut deposit_traces,
                    &mut total_refunded_cents,
                    dsi_principal,
                )? {
                    queue_changed = true;
                    break;
                }
                let ref_d = rf_ev.eff;
                mark_later_skip_months(ref_d, &bills, &bill_dates);
                while mob_rf_lc_idx < mob_lifecycle_dates.len() && mob_lifecycle_dates[mob_rf_lc_idx] < ref_d {
                    let d = mob_lifecycle_dates[mob_rf_lc_idx];
                    mob_rf_lc_idx += 1;
                    advance_mob_to(
                        d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                        &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                        &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early,
                        &mut bills, &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                    )?;
                    apply_mob_int_adjs_up_to(d, &mut mob_int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_bal_mod_history)?;
                    while mob_forgive_idx < forgive_events.len()
                        && forgive_events[mob_forgive_idx].0 <= d
                        && !forgive_events[mob_forgive_idx].5
                    {
                        let fd = forgive_events[mob_forgive_idx].0;
                        apply_mob_forgiveness_up_to(
                            fd, true, &mut mob_forgive_idx, &mut mob_int_adj_idx, &mut dsi_principal,
                            &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int, &mut mob_at_end_released,
                            &mut set_aside_cents, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                            &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut total_forgiven_cents,
                            &mut paid_off_date, &mut mob_paid_off_early, &mut dated_fees, &mut bills,
                            &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                        )?;
                    }
                    apply_mob_cap_and_set_aside_up_to(
                        d, false, &mut mob_cap_idx, &mut mob_sa_idx, &mut mob_int_adj_idx, &mut dsi_principal,
                        &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int, &mut mob_at_end_released,
                        &mut set_aside_cents, &mut total_capitalized_principal_cents,
                        &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents,
                        &mut mob_next_bill_idx, &mut mob_last_assessed_date, &mut dsi_bal_mod_idx,
                        &mut mob_bal_mod_history, &mut mob_paid_off_early, &mut dated_fees, &mut bills,
                        &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                    )?;
                    for (mi, mev) in modify_events.iter().enumerate().skip(modify_idx) {
                        if mev.eff > d {
                            break;
                        }
                        advance_mob_to(
                            d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                            &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                            &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early,
                            &mut bills, &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                        )?;
                        apply_mob_int_adjs_up_to(d, &mut mob_int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_bal_mod_history)?;
                        // #190: Charge pre-modify stub before settling Phase A ahead of a refund, and mark the open bill BY_DAYS.
                        if !modify_settled_cell.borrow()[mi] && d > mob_last_assessed_date && dsi_principal > 0 {
                            let wps = wps_for_bill(mob_last_assessed_date, d, mob_next_bill_idx, &bills, &bill_dates, &period_anchor_days);
                            let pre_stub = compute_mob_partial_stub(
                                mob_last_assessed_date,
                                d,
                                mob_basis(dsi_principal, mob_next_bill_idx, bill_dates.len()),
                                &mob_bal_mod_history,
                                None,
                                wps,
                                Some(&mut accrual_lines),
                                "Monthly-on-balance pre-modify stub",
                            )?;
                            dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, pre_stub, "mobPreModifyStub")?;
                            mob_last_assessed_date = d;
                            if let Some(open) = bills.get(mob_next_bill_idx) {
                                mob_forced_by_days.borrow_mut().insert(open.bill_no);
                            }
                        }
                        settle_modify_phase_a(
                            mi, &mut dsi_principal, &mut dsi_unpaid_interest,
                            Some(&mut mob_at_end_deferred_int), &mut set_aside_cents,
                            &mut total_forgiven_cents, &mut total_capitalized_principal_cents,
                            &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents,
                        )?;
                    }
                }
                advance_mob_to(
                    ref_d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                    &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                    &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early,
                    &mut bills, &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                )?;
                for (md, amt) in bal_mod_reopens_mob.borrow_mut().drain(..) {
                    if let Some(po_d) = paid_off_date {
                        settled_on_any = settled_on_any.or(Some(po_d));
                        reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                        paid_off_date = None;
                        rebuild_reopened_bills_after_payoff(
                            po_d, md, amt, 0, true, false, active_regular_pmt,
                            input.billing_model, input.convention, input.rounding_mode,
                            use_anchor_for_conv, effective_first_anchor,
                            effective_base_rate_m, &rate_overrides_m, &anchor_schedule.borrow(),
                            &period_anchor_days, &period_freqs_cell.borrow(), &period_sm_pairs_cell.borrow(), active_freq_cell.get(),
                            active_sm_pair, mob_period_by_days, &mut bills, &bill_dates,
                            &mut deposit_traces, &mut bill_reopen_due_floor, &rate_timeline,
                        )?;
                    }
                }
                let was_paid_off = mob_paid_off_early
                    || (dsi_principal == 0 && set_aside_cents == 0 && dsi_unpaid_interest <= 0);
                let nsc_rf = non_slice_credits_for(&bills);
                sync_bill_payment_slices_to_totals(&mut bills, &mut deposit_traces, &nsc_rf);
                split_bill_lines_like_payments(&mut bills, &mut deposit_traces);
                let due_rem_before_rf: i64 = bills
                    .iter()
                    .zip(bill_dates.iter())
                    .filter(|(_, &(_, d))| d <= ref_d)
                    .map(|(b, _)| {
                        let uf = if input.fees_count_toward_delinquency {
                            (b.scheduled_fees_cents - b.paid_fees_cents).max(0)
                        } else {
                            0
                        };
                        (b.remaining_due_cents - uf).max(0)
                    })
                    .fold(0i64, i64::saturating_add);
                let rf_out = apply_cash_refund_event(
                    input,
                    ref_d,
                    &rf_ev.refund,
                    rf_ev.linked_dep_id.as_deref(),
                    rf_ev.adhoc_dep,
                    was_paid_off,
                    dsi_principal,
                    &mut total_refunded_cents,
                    &mut total_overpayment_cents,
                    &mut deposit_traces,
                    &mut bills,
                    &bill_dates,
                    &mut bill_reopen_due_floor,
                    &mut dated_fees,
                    &mut bill_gap_credits.borrow_mut(),
                )?;
                let (rev_prin, rev_int) = (rf_out.rev_prin, rf_out.rev_int);
                if rev_prin > 0 || rev_int > 0 {
                    let po_prev = paid_off_date;
                    if was_paid_off && settled_on_any.is_none() {
                        settled_on_any = po_prev.or(Some(ref_d));
                    }
                    if was_paid_off {
                        reopened_on_any = Some(reopened_on_any.map_or(ref_d, |e| e.max(ref_d)));
                        paid_off_date = None;
                        mob_paid_off_early = false;
                        while mob_next_bill_idx < bill_dates.len() && bill_dates[mob_next_bill_idx].1 <= ref_d {
                            mob_last_assessed_date = bill_dates[mob_next_bill_idx].1;
                            mob_next_bill_idx += 1;
                        }
                        // Keep the period's own start date: `mob_bal_mod_history` splits by days so days before `ref_d` accrue $0 (#153).
                    }
                    let before_p = dsi_principal;
                    let old_ob = mob_open_billed_prin.get();
                    dsi_principal = checked_add_i64(dsi_principal, rev_prin, "mobRefundPrin")?;
                    dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, rev_int, "mobRefundInt")?;
                    if rev_prin > 0 {
                        let new_ob = if mob_due_date_mode {
                            let due_rem_after_rf: i64 = bills
                                .iter()
                                .zip(bill_dates.iter())
                                .filter(|(_, &(_, d))| d <= ref_d)
                                .map(|(b, _)| {
                                    let uf = if input.fees_count_toward_delinquency {
                                        (b.scheduled_fees_cents - b.paid_fees_cents).max(0)
                                    } else {
                                        0
                                    };
                                    (b.remaining_due_cents - uf).max(0)
                                })
                                .fold(0i64, i64::saturating_add);
                            let reopened_due_prin = (due_rem_after_rf - due_rem_before_rf - rev_int)
                                .clamp(0, rev_prin);
                            old_ob.saturating_add(reopened_due_prin).min(dsi_principal)
                        } else {
                            old_ob
                        };
                        mob_open_billed_prin.set(new_ob);
                        // Always split by days so zero interest is charged for days before `ref_d` (#147).
                        push_mob_basis_delta(
                            &mut mob_bal_mod_history, ref_d, before_p, dsi_principal, old_ob, new_ob, true, None, 0,
                        );
                    }
                    while let Some(&(ebi, prev_la, d_ui, d_ae, d_ob, ln_start, ln_end, c_i, s_i, f_i)) =
                        mob_early_assessed.last()
                    {
                        if mob_next_bill_idx == ebi + 1
                            && bill_dates[ebi].1 > ref_d
                            && bills[ebi].total_paid_cents == 0
                            && !mob_paid_off_early
                            && mob_cap_idx == c_i
                            && mob_sa_idx == s_i
                            && mob_forgive_idx == f_i
                        {
                            mob_early_assessed.pop();
                            mob_next_bill_idx = ebi;
                            mob_last_assessed_date = prev_la;
                            dsi_unpaid_interest = dsi_unpaid_interest.saturating_sub(d_ui);
                            mob_at_end_deferred_int = mob_at_end_deferred_int.saturating_sub(d_ae);
                            mob_open_billed_prin.set(mob_open_billed_prin.get().saturating_sub(d_ob).max(0));
                            if ln_end > ln_start && accrual_lines.len() >= ln_end {
                                accrual_lines.drain(ln_start..ln_end);
                            }
                        } else {
                            break;
                        }
                    }
                    if was_paid_off {
                        rebuild_reopened_bills_after_payoff(
                            po_prev.unwrap_or(ref_d), ref_d, rev_prin, rev_int, false,
                            paid_ahead_for_refund(rf_ev.linked_dep_id.as_deref()), active_regular_pmt,
                            input.billing_model, input.convention, input.rounding_mode,
                            use_anchor_for_conv, effective_first_anchor,
                            effective_base_rate_m, &rate_overrides_m, &anchor_schedule.borrow(),
                            &period_anchor_days, &period_freqs_cell.borrow(), &period_sm_pairs_cell.borrow(), active_freq_cell.get(),
                            active_sm_pair, mob_period_by_days, &mut bills, &bill_dates,
                            &mut deposit_traces, &mut bill_reopen_due_floor, &rate_timeline,
                        )?;
                    }
                }
                if on_due_date_mode && wake_held_deposit(&mut dep_queue, &bills, &bill_dates, ref_d) {
                    queue_changed = true;
                    break;
                }
            }
            if queue_changed || wake_only {
                continue;
            }
            let mut q = dep_queue.remove(pick_idx.unwrap());
            let eff_owned = q.exec_date;
            let eff = &eff_owned;
            let dep = q.dep;
            if dep.is_adhoc_refund {
                continue;
            }
            if !q.initial_refund_counted {
                q.returned_as_of = deposit_returned_as_of(dep, snapshot, as_known_on)?;
                for r in &dep.refunds {
                    if !event_known_on(&r.entered_date, as_known_on)? {
                        continue;
                    }
                    if Ymd::parse(&r.effective_date).is_some_and(|d| {
                        d <= snapshot && (r.mode == RefundMode::BackdatedReversal || d <= q.orig_eff)
                    }) {
                        q.refunded_as_of =
                            checked_add_i64(q.refunded_as_of, r.amount_cents.max(0), "refundedCents")?;
                        q.active_refunds_as_of.push(r.clone());
                    }
                }
                q.initial_refund_counted = true;
                let applied_now_init =
                    dep.active && !q.returned_as_of && !dep.is_adhoc_refund && q.orig_eff <= snapshot;
                if applied_now_init {
                    total_refunded_cents =
                        checked_add_i64(total_refunded_cents, q.refunded_as_of, "totalRefundedCents")?;
                }
            }
            let returned_as_of = q.returned_as_of;
            let refunded_as_of = q.refunded_as_of;
            let active_refunds_as_of = q.active_refunds_as_of.clone();
            let net_cash = (dep.amount_cents - refunded_as_of).max(0);
            let applied_now = dep.active && !returned_as_of && !dep.is_adhoc_refund && *eff <= snapshot;

            if !applied_now || net_cash == 0 {
                deposit_traces.push(DepositAllocationTrace {
                    deposit_id: dep.id.clone(),
                    effective_date: eff.to_iso(),
                    channel: dep.channel.clone(),
                    note: dep.note.clone(),
                    gross_amount_cents: dep.amount_cents,
                    refunded_cents: refunded_as_of,
                    net_applied_cents: 0,
                    excess_to_principal_cents: 0,
                    unallocated_excess_cents: 0,
                    allocated_fees_cents: 0,
                    allocated_interest_cents: 0,
                    allocated_principal_cents: 0,
                    loan_principal_before_cents: dsi_principal,
                    loan_principal_after_cents: dsi_principal,
                    bills_touched: Vec::new(),
                    bill_allocations: Vec::new(),
                    refunds: active_refunds_as_of,
                    active: dep.active && !returned_as_of,
                    applied_as_of_snapshot: applied_now,
                    held_until_due_date: None,
                });
                continue;
            }
            if let Some(hook) = late_fee_hook.as_deref_mut() {
                flush_late_fee_cutoffs(
                    Some(*eff),
                    hook,
                    &bills,
                    &bill_dates,
                    dsi_principal,
                    &mut dated_fees,
                    false,
                )?;
            }

            let run_same_day_lc = post_snapshot_dep_start.is_some_and(|s| q.seq >= s);
            while mob_lc_idx < mob_lifecycle_dates.len()
                && (if run_same_day_lc {
                    mob_lifecycle_dates[mob_lc_idx] <= *eff
                } else {
                    mob_lifecycle_dates[mob_lc_idx] < *eff
                })
            {
                let d = mob_lifecycle_dates[mob_lc_idx];
                mob_lc_idx += 1;
                mob_rf_lc_idx = mob_rf_lc_idx.max(mob_lc_idx);
                run_mob_lifecycle_day!(d);
            }
            // Same-day partial FORGIVE (forgiveRemaining: false), ADD_TO_PRINCIPAL and SET_ASIDE come before today's payment (#134).
            apply_mob_forgiveness_up_to(
                *eff, true, &mut mob_forgive_idx, &mut mob_int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                &mut mob_at_end_deferred_int, &mut mob_at_end_released, &mut set_aside_cents,
                &mut mob_next_bill_idx, &mut mob_last_assessed_date, &mut dsi_bal_mod_idx,
                &mut mob_bal_mod_history, &mut total_forgiven_cents, &mut paid_off_date,
                &mut mob_paid_off_early, &mut dated_fees, &mut bills, &bill_dates,
                &period_anchor_days, &is_io_bill, &mut accrual_lines,
            )?;
            // Same-day ADD_TO_PRINCIPAL and SET_ASIDE come before today's payment too (#134).
            apply_mob_cap_and_set_aside_up_to(
                *eff, false, &mut mob_cap_idx, &mut mob_sa_idx, &mut mob_int_adj_idx, &mut dsi_principal,
                &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int, &mut mob_at_end_released,
                &mut set_aside_cents, &mut total_capitalized_principal_cents,
                &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents,
                &mut mob_next_bill_idx, &mut mob_last_assessed_date, &mut dsi_bal_mod_idx,
                &mut mob_bal_mod_history, &mut mob_paid_off_early, &mut dated_fees, &mut bills,
                &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
            )?;
            // Issue #51: Chronological RE_AGE before this payment
            apply_re_age_up_to(
                *eff, &mut re_age_idx, &mut bills, &mut bill_dates, &mut deferred_carried_after,
                &mut next_bill_carried_after, &mut at_end_carried_after,
                &mut period_anchor_days, &mut is_io_bill, &mut warnings, post_last_bill_anchor, active_sm_pair,
            )?;

            // Issue #75.3 & #183: Honor `earlyInstallments: ON_DUE_DATE` in MONTHLY_ON_BALANCE via `dep_queue`.
            let mob_eff = *eff;
            if input.early_installments == EarlyInstallmentRule::OnDueDate && dep.apply_to.is_empty() {
                if let Some((bi, _)) = bills.iter().enumerate().find(|(_, b)| b.remaining_due_cents > 0) {
                    let next_due = bill_dates[bi].1;
                    if *eff < next_due && net_cash <= bills[bi].remaining_due_cents {
                        q.exec_date = next_due;
                        q.was_held = true;
                        park_deposit(&mut dep_queue, q);
                        continue;
                    }
                }
            }

            advance_mob_to(
                mob_eff,
                &mut dsi_principal,
                &mut dsi_unpaid_interest,
                &mut mob_at_end_deferred_int,
                &mut mob_at_end_released,
                &mut mob_next_bill_idx,
                &mut mob_last_assessed_date,
                &mut dsi_bal_mod_idx,
                &mut mob_bal_mod_history,
                &mut mob_paid_off_early,
                &mut bills,
                &bill_dates,
                &period_anchor_days,
                &is_io_bill,
                &mut accrual_lines,
            )?;
            apply_mob_int_adjs_up_to(
                mob_eff,
                &mut mob_int_adj_idx,
                &mut dsi_principal,
                &mut dsi_unpaid_interest,
                &mut mob_bal_mod_history,
            )?;
            let _ = try_close_mob_by_credit_on(
                mob_eff, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                &mut mob_at_end_released, &mut set_aside_cents, &mut mob_next_bill_idx,
                &mut mob_last_assessed_date, &mut dsi_bal_mod_idx, &mut mob_int_adj_idx,
                &mut mob_bal_mod_history, &mut mob_paid_off_early, &mut unused_interest_credit_cents,
                &mut paid_off_date, &mut bills, &bill_dates, &period_anchor_days, &is_io_bill,
                &dated_fees, &mut accrual_lines, &mut warnings,
            )?;

            let active_buckets: Vec<String> = if !dep.apply_to.is_empty() {
                dep.apply_to.clone()
            } else if input.allocation_strategy == AllocationStrategy::CustomOrder {
                default_waterfall.clone()
            } else {
                vec!["FEES".into(), "INTEREST".into(), "PRINCIPAL".into()]
            };
            let is_principal_only = active_buckets.len() == 1 && active_buckets[0] == "PRINCIPAL";

            // Issue #49, #56, #74, #141, #142, #149: Always check payment against the day's payoff quote BEFORE early-window/regular logic!
            let dep_excess_to_prin = match dep.excess_to {
                Some(DepositExcessPolicy::Principal) => true,
                Some(DepositExcessPolicy::NextBills) => false,
                None => input.convert_excess_to_principal,
            };
            // The part of this payment that settles what is overdue, when the rest pays the next bill (#149).
            let mut overdue_part = 0i64;
            let mut mob_unused_credit_applied_this_dep = 0i64;
            // After the last due date no bill is left to charge the days since then on, so every payment
            // that can reach interest or principal charges them first (#141, #145 Small #22).
            let mob_after_last_due = mob_next_bill_idx >= bill_dates.len();
            let mob_pays_int_or_prin = active_buckets.iter().any(|b| b == "INTEREST" || b == "PRINCIPAL");
            let mut mob_settled_as_payoff = false;
            let (mob_multi_early_eligible, mob_early_assessed_first_bi, mob_dep_early_window, mob_can_reach_interest) =
                if (!is_principal_only || (mob_after_last_due && mob_pays_int_or_prin))
                && !mob_paid_off_early
                && dsi_principal > 0
            {
                // The payoff quote leaves out the fee of a bill that is open but not due yet (`preBillDays`); so does a payoff.
                let fees_due_now = sum_unpaid_fees_at(mob_eff, &bills, &bill_dates, &dated_fees)?;

                let has_upcoming_bill = mob_next_bill_idx < bill_dates.len()
                    && mob_eff < bill_dates[mob_next_bill_idx].1
                    && !mob_forced_by_days.borrow().contains(&bills[mob_next_bill_idx].bill_no);
                let stub_preview = if mob_eff > mob_last_assessed_date {
                    let wps = wps_for_bill(mob_last_assessed_date, mob_eff, mob_next_bill_idx, &bills, &bill_dates, &period_anchor_days);
                    compute_mob_partial_stub(
                        mob_last_assessed_date,
                        mob_eff,
                        mob_basis(dsi_principal, mob_next_bill_idx, bill_dates.len()),
                        &mob_bal_mod_history,
                        has_upcoming_bill.then(|| mob_period_ppy_at(mob_next_bill_idx)),
                        wps,
                        None,
                        "Monthly-on-balance partial-month payoff accrual",
                    )?
                } else if input.credit_unused_days_on_payoff && mob_eff < mob_last_assessed_date {
                    // Issue #56 & #74: refund unused days already paid inside an early-payment window
                    let wps = bill_dates
                        .iter()
                        .position(|&(_, d)| d == mob_last_assessed_date)
                        .and_then(|cbi| wps_for_bill(mob_eff, mob_last_assessed_date, cbi, &bills, &bill_dates, &period_anchor_days));
                    -compute_mob_partial_stub(
                        mob_eff,
                        mob_last_assessed_date,
                        mob_basis(dsi_principal, mob_next_bill_idx, bill_dates.len()),
                        &mob_bal_mod_history,
                        None,
                        wps,
                        None,
                        "Monthly-on-balance unused-day payoff credit",
                    )?
                } else {
                    0
                };
                let quote_int_with_stub = checked_add_i64(
                    checked_add_i64(dsi_unpaid_interest, mob_at_end_deferred_int, "mobPayoffNeed")?,
                    stub_preview,
                    "mobPayoffNeed",
                )?;
                let mob_prin_and_sa = checked_add_i64(dsi_principal, set_aside_cents, "mobPayoffNeed")?;
                let excess_mob_credit = (-quote_int_with_stub).max(0).min(mob_prin_and_sa);
                let full_payoff_needed = checked_add_i64(
                    checked_add_i64(fees_due_now, quote_int_with_stub.max(0), "mobPayoffNeed")?,
                    mob_prin_and_sa - excess_mob_credit,
                    "mobPayoffNeed",
                )?;

                let pays = |part: &str| active_buckets.iter().any(|b| b == part);
                let pays_all = pays("PRINCIPAL")
                    && (pays("INTEREST") || quote_int_with_stub <= 0)
                    && (pays("FEES") || fees_due_now == 0);
                let clears_principal = cash_to_clear_principal(
                    &active_buckets,
                    fees_due_now,
                    dsi_unpaid_interest,
                    checked_add_i64(dsi_principal, set_aside_cents, "mobPayoffNeed")?,
                );
                let mut settled_as_payoff_or_near_payoff = false;
                let mob_reb_eff = if pays_all
                    && input.origination_fee_rebate_method != OriginationFeeRebateMethod::None
                    && input.origination_fee_cents > 0
                {
                    let all_due_y: Vec<Ymd> = bill_dates.iter().map(|&(_, d)| d).collect();
                    calc_origination_fee_rebate(
                        input.origination_fee_rebate_method,
                        input.origination_fee_cents,
                        start,
                        all_due_y.last().copied(),
                        &all_due_y,
                        mob_eff,
                        input.rounding_mode,
                    )?
                    .min(full_payoff_needed)
                } else {
                    0
                };
                if pays_all && net_cash >= full_payoff_needed - mob_reb_eff {
                    if stub_preview > 0 {
                        let wps = wps_for_bill(mob_last_assessed_date, mob_eff, mob_next_bill_idx, &bills, &bill_dates, &period_anchor_days);
                        let stub = compute_mob_partial_stub(
                            mob_last_assessed_date,
                            mob_eff,
                            mob_basis(dsi_principal, mob_next_bill_idx, bill_dates.len()),
                            &mob_bal_mod_history,
                            has_upcoming_bill.then(|| mob_period_ppy_at(mob_next_bill_idx)),
                            wps,
                            Some(&mut accrual_lines),
                            "Monthly-on-balance partial-month payoff accrual",
                        )?;
                        dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, stub, "mobUnpaidInterestCents")?;
                    } else if stub_preview < 0 {
                        // Issue #74: credit unused days on payoff as an interest credit so totalPaidPrincipal
                        // repays 100% of principal and totalPaidInterest nets out the credit cleanly!
                        let credit = -stub_preview;
                        unused_interest_credit_cents = checked_add_i64(
                            unused_interest_credit_cents,
                            credit,
                            "unusedInterestCreditCents",
                        )?;
                        let off_unpaid = credit.min(dsi_unpaid_interest.max(0));
                        dsi_unpaid_interest -= off_unpaid;
                        mob_unused_credit_applied_this_dep = credit - off_unpaid;
                    }
                    if mob_at_end_deferred_int > 0 {
                        dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, mob_at_end_deferred_int, "mobUnpaidInterestCents")?;
                        mob_at_end_deferred_int = 0;
                        mob_at_end_released = true;
                    }
                    // Issue #150: Apply remaining negative unpaid interest credit (from interestAdjustments,
                    // FORGIVE, or negative opening) against payoff without discarding it at closing.
                    if dsi_unpaid_interest < 0 {
                        let raw_extra = -dsi_unpaid_interest;
                        let avail_prin_sa =
                            (mob_prin_and_sa - mob_unused_credit_applied_this_dep).max(0);
                        let extra_credit = raw_extra.min(avail_prin_sa);
                        emit_credit_exceeds_balance_warning(
                            &mut warnings,
                            Some(dep.id.clone()),
                            mob_eff,
                            raw_extra,
                            avail_prin_sa,
                            extra_credit,
                        );
                        if extra_credit > 0 {
                            unused_interest_credit_cents = checked_add_i64(
                                unused_interest_credit_cents,
                                extra_credit,
                                "unusedInterestCreditCents",
                            )?;
                            mob_unused_credit_applied_this_dep = checked_add_i64(
                                mob_unused_credit_applied_this_dep,
                                extra_credit,
                                "unusedInterestCreditCents",
                            )?;
                        }
                        dsi_unpaid_interest = 0;
                    }
                    if mob_reb_eff > 0 {
                        let max_prin_sa_reb =
                            (dsi_principal + set_aside_cents - mob_unused_credit_applied_this_dep)
                                .max(0);
                        let off_p = mob_reb_eff.min(dsi_principal).min(max_prin_sa_reb);
                        dsi_principal -= off_p;
                        let mut r_left = mob_reb_eff - off_p;
                        let max_sa_reb = (max_prin_sa_reb - off_p).max(0);
                        if r_left > 0 && set_aside_cents > 0 && max_sa_reb > 0 {
                            let off_s = r_left.min(set_aside_cents).min(max_sa_reb);
                            set_aside_cents -= off_s;
                            r_left -= off_s;
                        }
                        if r_left > 0 && dsi_unpaid_interest > 0 {
                            let off_i = r_left.min(dsi_unpaid_interest);
                            dsi_unpaid_interest -= off_i;
                        }
                        settled_origination_fee_rebate_cents = mob_reb_eff;
                    }
                    mob_last_assessed_date = mob_eff;
                    mob_paid_off_early = true;
                    settled_as_payoff_or_near_payoff = true;
                } else if (mob_after_last_due && mob_pays_int_or_prin)
                    || clears_principal.is_some_and(|need| net_cash >= need)
                {
                    // Issue #49 Rule 2 (near-payoff) & #141 (post-maturity): pays all principal (or after last due) ->
                    // accrue stub interest to mob_eff and leave exact shortfall owed without closing!
                    if stub_preview > 0 {
                        let wps = wps_for_bill(mob_last_assessed_date, mob_eff, mob_next_bill_idx, &bills, &bill_dates, &period_anchor_days);
                        let stub = compute_mob_partial_stub(
                            mob_last_assessed_date,
                            mob_eff,
                            mob_basis(dsi_principal, mob_next_bill_idx, bill_dates.len()),
                            &mob_bal_mod_history,
                            has_upcoming_bill.then(|| mob_period_ppy_at(mob_next_bill_idx)),
                            wps,
                            Some(&mut accrual_lines),
                            "Monthly-on-balance partial-month near-payoff accrual",
                        )?;
                        dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, stub, "mobUnpaidInterestCents")?;
                    }
                    mob_last_assessed_date = mob_eff;
                    settled_as_payoff_or_near_payoff = true;
                }

                // Rule 3: regular payment arriving shortly before its due date pays that bill's interest in full
                // (#145 Small #1: skip early assessment when the payment can't reach interest after fees)
                let int_pos = active_buckets.iter().position(|b| b == "INTEREST");
                let fees_before_int = int_pos.is_some_and(|ip| {
                    active_buckets[..ip].iter().any(|b| b == "FEES")
                });
                let can_reach_interest =
                    int_pos.is_some() && (!fees_before_int || net_cash > fees_due_now);
                let dep_early_window = dep
                    .early_payment_window_days
                    .or(input.early_payment_window_days)
                    .unwrap_or_else(|| active_freq_cell.get().default_early_payment_window_days());
                let early_win_check = |idx: usize| -> bool {
                    idx < bills.len()
                        && dep_early_window > 0
                        && {
                            let de = mob_eff.days_between(bill_dates[idx].1);
                            de > 0 && de <= dep_early_window as i64
                        }
                };
                let mut early_assessed_first_bi: Option<usize> = None;
                let mut multi_early_eligible = false;
                if !settled_as_payoff_or_near_payoff && can_reach_interest {
                    let in_early_window = early_win_check(mob_next_bill_idx);
                    if in_early_window {
                        let has_unpaid_past_or_current_bill = bills
                            .iter()
                            .zip(bill_dates.iter())
                            .any(|(b, &(_, dy))| dy <= mob_eff && b.remaining_due_cents > 0);
                        if dsi_unpaid_interest > 0 || has_unpaid_past_or_current_bill {
                            // Catching up (#149): what is overdue comes first, and the rest pays the next bill.
                            let (mut due, mut due_fees, mut open_fees) = (0i64, 0i64, 0i64);
                            for (b, &(open_ymd, due_ymd)) in bills.iter().zip(bill_dates.iter()) {
                                let fee = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                                if open_ymd <= mob_eff {
                                    open_fees = checked_add_i64(open_fees, fee, "openBillFeesCents")?;
                                }
                                if due_ymd <= mob_eff {
                                    due_fees = checked_add_i64(due_fees, fee, "dueBillFeesCents")?;
                                    due = checked_add_i64(due, (b.remaining_due_cents - fee).max(0), "dueBillsCents")?;
                                }
                            }
                            let pays_fees = active_buckets.iter().any(|b| b == "FEES");
                            let fees_due_now_cu = sum_unpaid_fees_at(mob_eff, &bills, &bill_dates, &dated_fees)?;
                            let fees = if pays_fees { fees_due_now_cu - due_fees + open_fees } else { 0 };
                            let need = cash_to_catch_up(&active_buckets, fees, open_fees, dsi_unpaid_interest, due, input);
                            overdue_part = need.filter(|&n| net_cash > n && !dep_excess_to_prin).unwrap_or(0);
                            multi_early_eligible = overdue_part > 0;
                        } else {
                            let bi = mob_next_bill_idx;
                            mob_next_bill_idx += 1;
                            let prev_la = mob_last_assessed_date;
                            let prev_ui = dsi_unpaid_interest;
                            let prev_ae = mob_at_end_deferred_int;
                            let prev_ob = mob_open_billed_prin.get();
                            let lines_start = accrual_lines.len();
                            assess_mob_bill(
                                bi,
                                dsi_principal,
                                &mut dsi_unpaid_interest,
                                &mut mob_at_end_deferred_int,
                                &mut mob_at_end_released,
                                &mut mob_last_assessed_date,
                                &mob_bal_mod_history,
                                &mut bills,
                                &bill_dates,
                                &period_anchor_days,
                                &is_io_bill,
                                &mut accrual_lines,
                            )?;
                            mob_early_assessed.push((
                                bi,
                                prev_la,
                                dsi_unpaid_interest.saturating_sub(prev_ui),
                                mob_at_end_deferred_int.saturating_sub(prev_ae),
                                mob_open_billed_prin.get().saturating_sub(prev_ob),
                                lines_start,
                                accrual_lines.len(),
                                mob_cap_idx,
                                mob_sa_idx,
                                mob_forgive_idx,
                            ));
                            early_assessed_first_bi = Some(bi);
                            multi_early_eligible = !dep_excess_to_prin;
                        }
                    }
                }

                // Expose multi-bill early-window state to the allocation loop below (#211 Small #2).
                mob_settled_as_payoff = settled_as_payoff_or_near_payoff;
                (multi_early_eligible, early_assessed_first_bi, dep_early_window, can_reach_interest)
            } else {
                (false, None, 0u32, false)
            };

            let loan_prin_before = dsi_principal;
            let bill_rem_before: Vec<i64> = bills.iter().map(|b| b.remaining_due_cents).collect();
            let mut remaining = if overdue_part > 0 { overdue_part } else { net_cash };
            let mut held_cash = if overdue_part > 0 { net_cash - overdue_part } else { 0i64 };
            let mut dep_fees = 0i64;
            let mut dep_int = 0i64;
            let mut dep_prin = 0i64;
            let mut touched: Vec<u32> = Vec::new();
            let mut bill_allocs: Vec<DepositBillAllocation> = Vec::new();
            let dep_split_by_days = dep
                .extra_principal_rule
                .map(|r| r == PartialMonthMode::ByDays)
                .unwrap_or(mob_extra_by_days_default);

            if mob_unused_credit_applied_this_dep > 0 {
                // Issue #74 & #150: credit refunded unused interest so principal gets full repayment while net cash balances!
                let credit_for_prin = mob_unused_credit_applied_this_dep
                    .min(checked_add_i64(dsi_principal, set_aside_cents, "mobPrinSaCredit")?);
                dep_int = checked_sub_i64(dep_int, credit_for_prin, "depositInterestCreditCents")?;
                remaining = checked_add_i64(remaining, credit_for_prin, "mobPayoffCreditBudget")?;
            }

            let mut open_due_prin_cap: i64 = if is_principal_only {
                0
            } else {
                bills
                    .iter()
                    .zip(bill_dates.iter())
                    .filter(|(b, &(_, due_ymd))| due_ymd <= mob_eff && b.remaining_due_cents > 0)
                    .map(|(b, _)| b.remaining_due_cents)
                    .fold(0i64, i64::saturating_add)
            };

            let mob_early_win_check = |idx: usize| -> bool {
                idx < bill_dates.len()
                    && mob_dep_early_window > 0
                    && {
                        let de = mob_eff.days_between(bill_dates[idx].1);
                        de > 0 && de <= mob_dep_early_window as i64
                    }
            };
            // If step 0 assessed an early bill and another bill is also inside earlyPaymentWindowDays,
            // pay only the first bill first so principal steps down before assessing the next (#211 Small #2).
            if mob_multi_early_eligible
                && overdue_part == 0
                && !dep_excess_to_prin
                && mob_can_reach_interest
                && !mob_settled_as_payoff
                && mob_early_win_check(mob_next_bill_idx)
            {
                if let Some(bi) = mob_early_assessed_first_bi {
                    let b = &bills[bi];
                    let b_open_fee = if bill_dates[bi].0 <= mob_eff {
                        (b.scheduled_fees_cents - b.paid_fees_cents).max(0)
                    } else {
                        0
                    };
                    let open_fees_step: i64 = bills
                        .iter()
                        .zip(bill_dates.iter())
                        .filter(|&(_, &(open_ymd, _))| open_ymd <= mob_eff)
                        .map(|(bl, _)| (bl.scheduled_fees_cents - bl.paid_fees_cents).max(0))
                        .fold(0i64, i64::saturating_add);
                    let fees_due_step = if active_buckets.iter().any(|bk| bk == "FEES") {
                        sum_unpaid_fees_at(mob_eff, &bills, &bill_dates, &dated_fees)?
                    } else {
                        0
                    };
                    let due_step = (b.remaining_due_cents - b_open_fee).max(0);
                    if let Some(need_step) = cash_to_catch_up(
                        &active_buckets,
                        fees_due_step,
                        open_fees_step,
                        dsi_unpaid_interest,
                        due_step,
                        input,
                    ) {
                        if remaining > need_step {
                            held_cash = remaining - need_step;
                            remaining = need_step;
                        }
                    }
                }
            }

            let max_early_steps = bills.len() + 2;
            for step in 0..max_early_steps {
                if step > 0 {
                    if held_cash <= 0 {
                        break;
                    }
                    remaining = checked_add_i64(remaining, held_cash, "mobRestCents")?;
                    held_cash = 0;
                    if dsi_principal == 0
                        || !mob_multi_early_eligible
                        || dep_excess_to_prin
                        || !mob_can_reach_interest
                        || mob_settled_as_payoff
                        || !mob_early_win_check(mob_next_bill_idx)
                    {
                        break;
                    }
                    let bi = mob_next_bill_idx;
                    mob_next_bill_idx += 1;
                    let prev_la = mob_last_assessed_date;
                    let prev_ui = dsi_unpaid_interest;
                    let prev_ae = mob_at_end_deferred_int;
                    let prev_ob = mob_open_billed_prin.get();
                    let lines_start = accrual_lines.len();
                    assess_mob_bill(
                        bi,
                        dsi_principal,
                        &mut dsi_unpaid_interest,
                        &mut mob_at_end_deferred_int,
                        &mut mob_at_end_released,
                        &mut mob_last_assessed_date,
                        &mob_bal_mod_history,
                        &mut bills,
                        &bill_dates,
                        &period_anchor_days,
                        &is_io_bill,
                        &mut accrual_lines,
                    )?;
                    mob_early_assessed.push((
                        bi,
                        prev_la,
                        dsi_unpaid_interest.saturating_sub(prev_ui),
                        mob_at_end_deferred_int.saturating_sub(prev_ae),
                        mob_open_billed_prin.get().saturating_sub(prev_ob),
                        lines_start,
                        accrual_lines.len(),
                        mob_cap_idx,
                        mob_sa_idx,
                        mob_forgive_idx,
                    ));
                    if mob_early_win_check(mob_next_bill_idx) {
                        let b = &bills[bi];
                        let b_open_fee = if bill_dates[bi].0 <= mob_eff {
                            (b.scheduled_fees_cents - b.paid_fees_cents).max(0)
                        } else {
                            0
                        };
                        let due_step = (b.remaining_due_cents - b_open_fee).max(0);
                        if let Some(need_step) = cash_to_catch_up(
                            &active_buckets,
                            0,
                            0,
                            dsi_unpaid_interest,
                            due_step,
                            input,
                        ) {
                            if remaining > need_step {
                                held_cash = remaining - need_step;
                                remaining = need_step;
                            }
                        }
                    }
                }
                for bucket in &active_buckets {
                    if remaining <= 0 {
                        break;
                    }
                    match bucket.as_str() {
                        "FEES" => {
                            for df in &mut dated_fees {
                                if remaining <= 0 {
                                    break;
                                }
                                if df.effective_date > mob_eff || df.waived_date.is_some_and(|wd| mob_eff >= wd) {
                                    continue;
                                }
                                let fee_due = (df.amount_cents - df.paid_cents).max(0);
                                let pf = remaining.min(fee_due);
                                if pf > 0 {
                                    remaining -= pf;
                                    df.paid_cents = checked_add_i64(df.paid_cents, pf, "datedFeePaidCents")?;
                                    df.paid_by.push(dep.id.clone());
                                    dep_fees = checked_add_i64(dep_fees, pf, "depositFeesCents")?;
                                }
                            }
                            // Issue #47: Never collect a perTermFees fee before its bill opens (`open_ymd > mob_eff`)
                            for (b, &(open_ymd, due_ymd)) in bills.iter_mut().zip(bill_dates.iter()) {
                                if remaining <= 0 {
                                    break;
                                }
                                if open_ymd > mob_eff || (mob_paid_off_early && due_ymd > mob_eff) {
                                    continue;
                                }
                                let fee_due = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                                let pf = remaining.min(fee_due);
                                if pf > 0 {
                                    remaining -= pf;
                                    b.paid_fees_cents = checked_add_i64(b.paid_fees_cents, pf, "paidFeesCents")?;
                                    b.total_paid_cents = checked_add_i64(b.total_paid_cents, pf, "billTotalPaidCents")?;
                                    b.remaining_due_cents = (b.remaining_due_cents - pf).max(0);
                                    if let Some(last_slice) = b.payments.last_mut().filter(|s| s.deposit_id == dep.id) {
                                        last_slice.allocated_fees_cents =
                                            checked_add_i64(last_slice.allocated_fees_cents, pf, "sliceFeeCents")?;
                                        last_slice.total_cents =
                                            checked_add_i64(last_slice.total_cents, pf, "sliceTotalCents")?;
                                    } else {
                                        b.payments.push(BillPaymentSlice {
                                            deposit_id: dep.id.clone(),
                                            effective_date: mob_eff.to_iso(),
                                            allocated_fees_cents: pf,
                                            allocated_interest_cents: 0,
                                            allocated_principal_cents: 0,
                                            total_cents: pf,
                                        });
                                    }
                                    b.split_payment = b.payments.len() > 1;
                                    dep_fees = checked_add_i64(dep_fees, pf, "depositFeesCents")?;
                                    if !touched.contains(&b.bill_no) {
                                        touched.push(b.bill_no);
                                    }
                                    if let Some(ex) = bill_allocs.iter_mut().find(|a| a.bill_no == b.bill_no) {
                                        ex.allocated_fees_cents =
                                            checked_add_i64(ex.allocated_fees_cents, pf, "baFee")?;
                                        ex.total_cents = checked_add_i64(ex.total_cents, pf, "baTot")?;
                                        ex.bill_remaining_after_cents = b.remaining_due_cents;
                                    } else {
                                        bill_allocs.push(DepositBillAllocation {
                                            bill_no: b.bill_no,
                                            due_date: b.due_date.clone(),
                                            allocated_fees_cents: pf,
                                            allocated_interest_cents: 0,
                                            allocated_principal_cents: 0,
                                            total_cents: pf,
                                            bill_remaining_after_cents: b.remaining_due_cents,
                                        });
                                    }
                                }
                            }
                        }
                        "INTEREST" => {
                            let int_owed = dsi_unpaid_interest.max(0);
                            let pi = remaining.min(int_owed);
                            dsi_unpaid_interest -= pi;
                            remaining -= pi;
                            dep_int = checked_add_i64(dep_int, pi, "depositInterestCents")?;
                        }
                        "PRINCIPAL" => {
                            let before_p = dsi_principal;
                            let old_ob = mob_open_billed_prin.get();
                            let pp1 = remaining.min(dsi_principal);
                            dsi_principal -= pp1;
                            remaining -= pp1;
                            let pp2 = if remaining > 0 && set_aside_cents > 0 {
                                let s = remaining.min(set_aside_cents);
                                set_aside_cents -= s;
                                remaining -= s;
                                s
                            } else {
                                0
                            };
                            let pp = checked_add_i64(pp1, pp2, "depositPrincipalCents")?;
                            dep_prin = checked_add_i64(dep_prin, pp, "depositPrincipalCents")?;
                            if pp1 > 0 {
                                let new_ob = if mob_due_date_mode {
                                    if is_principal_only {
                                        old_ob.min(dsi_principal)
                                    } else {
                                        (old_ob - pp1).max(0).min(dsi_principal)
                                    }
                                } else {
                                    old_ob
                                };
                                mob_open_billed_prin.set(new_ob);
                                let split_off_cap = if step > 0 { 0 } else { open_due_prin_cap.min(pp1) };
                                open_due_prin_cap = open_due_prin_cap.saturating_sub(split_off_cap);
                                push_mob_basis_delta(
                                    &mut mob_bal_mod_history, mob_eff, before_p, dsi_principal,
                                    old_ob, new_ob, dep_split_by_days, Some(mob_last_assessed_date),
                                    split_off_cap,
                                );
                            }
                        }
                        _ => unreachable!("buckets validated upfront"),
                    }
                }
            }
            // `AT_END` interest bears no interest: cash left once principal and set-aside are paid goes to it (#123, #128).
            if !is_principal_only
                && remaining > 0
                && mob_at_end_deferred_int > 0
                && dsi_principal == 0
                && set_aside_cents == 0
                && active_buckets.iter().any(|b| b == "INTEREST")
            {
                let pi_ae = remaining.min(mob_at_end_deferred_int);
                mob_at_end_deferred_int -= pi_ae;
                remaining -= pi_ae;
                dep_int = checked_add_i64(dep_int, pi_ae, "depositInterestCents")?;
            }

            let per_term_fees_this_dep: i64 = bill_allocs.iter().map(|a| a.allocated_fees_cents).sum();
            let dated_fees_this_dep = (dep_fees - per_term_fees_this_dep).max(0);
            let mut bill_budget = if is_principal_only {
                0i64
            } else {
                checked_add_i64(dep_int, dep_prin, "mobBillBudgetCents")?.max(0)
            };

            let paid_on = mob_eff.to_iso();
            let bill_order: Vec<usize> = match input.allocation_strategy {
                AllocationStrategy::Lifo => {
                    let mut due_now: Vec<usize> = (0..bills.len())
                        .filter(|&i| {
                            bills[i].remaining_due_cents > 0
                                && bills[i].due_date.as_str() <= paid_on.as_str()
                        })
                        .rev()
                        .collect();
                    let mut future: Vec<usize> = (0..bills.len())
                        .filter(|&i| {
                            bills[i].remaining_due_cents > 0
                                && bills[i].due_date.as_str() > paid_on.as_str()
                        })
                        .collect();
                    due_now.append(&mut future);
                    due_now
                }
                _ => bills_covered(&bills, &bill_dates, mob_eff, dep_excess_to_prin),
            };

            let prin_before_int = active_buckets
                .iter()
                .position(|s| s == "PRINCIPAL")
                .is_some_and(|pp| {
                    active_buckets
                        .iter()
                        .position(|s| s == "INTEREST")
                        .is_none_or(|ip| pp < ip)
                });
            let mut int_left = if is_principal_only { 0 } else { dep_int };
            let mut prin_left = if is_principal_only { 0 } else { dep_prin };

            for &bi in &bill_order {
                if bill_budget <= 0 {
                    break;
                }
                let b = &mut bills[bi];
                if b.remaining_due_cents <= 0 {
                    continue;
                }
                let (pi, pp) = if prin_before_int {
                    let f_rem_in_total = if input.fees_count_toward_delinquency {
                        (b.scheduled_fees_cents - b.paid_fees_cents).max(0)
                    } else {
                        0
                    };
                    let cap = bill_budget.min((b.remaining_due_cents - f_rem_in_total).max(0));
                    let pp = cap.min(prin_left);
                    prin_left -= pp;
                    let pi = (cap - pp).min(int_left);
                    int_left -= pi;
                    (pi, pp)
                } else {
                    let cap = bill_budget.min(b.remaining_due_cents);
                    let i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                    let p_rem = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                    let pi = cap.min(i_rem);
                    let pp = (cap - pi).min(p_rem);
                    (pi, pp)
                };
                let spent = checked_add_i64(pi, pp, "mobBillSpentCents")?;
                bill_budget -= spent;
                if spent > 0 {
                    b.paid_interest_cents = checked_add_i64(b.paid_interest_cents, pi, "paidInterestCents")?;
                    b.paid_principal_cents = checked_add_i64(b.paid_principal_cents, pp, "paidPrincipalCents")?;
                    b.total_paid_cents = checked_add_i64(b.total_paid_cents, spent, "billTotalPaidCents")?;
                    b.remaining_due_cents = (b.remaining_due_cents - spent).max(0);
                    if let Some(last_slice) = b.payments.last_mut().filter(|s| s.deposit_id == dep.id) {
                        last_slice.allocated_interest_cents =
                            checked_add_i64(last_slice.allocated_interest_cents, pi, "sliceIntCents")?;
                        last_slice.allocated_principal_cents =
                            checked_add_i64(last_slice.allocated_principal_cents, pp, "slicePrinCents")?;
                        last_slice.total_cents = checked_add_i64(last_slice.total_cents, spent, "sliceTotalCents")?;
                    } else {
                        b.payments.push(BillPaymentSlice {
                            deposit_id: dep.id.clone(),
                            effective_date: eff.to_iso(),
                            allocated_fees_cents: 0,
                            allocated_interest_cents: pi,
                            allocated_principal_cents: pp,
                            total_cents: spent,
                        });
                    }
                    if !touched.contains(&b.bill_no) {
                        touched.push(b.bill_no);
                    }
                    if let Some(existing) = bill_allocs.iter_mut().find(|a| a.bill_no == b.bill_no) {
                        existing.allocated_interest_cents =
                            checked_add_i64(existing.allocated_interest_cents, pi, "billAllocInterestCents")?;
                        existing.allocated_principal_cents =
                            checked_add_i64(existing.allocated_principal_cents, pp, "billAllocPrincipalCents")?;
                        existing.total_cents = checked_add_i64(existing.total_cents, spent, "billAllocTotalCents")?;
                        existing.bill_remaining_after_cents = b.remaining_due_cents;
                    } else {
                        bill_allocs.push(DepositBillAllocation {
                            bill_no: b.bill_no,
                            due_date: b.due_date.clone(),
                            allocated_fees_cents: 0,
                            allocated_interest_cents: pi,
                            allocated_principal_cents: pp,
                            total_cents: spent,
                            bill_remaining_after_cents: b.remaining_due_cents,
                        });
                    }
                }
            }

            if !is_principal_only {
                let _ = credit_dated_fee_gaps(
                    &dep.id,
                    mob_eff,
                    net_cash,
                    if fees_only(dep) { 0 } else { dated_fees_this_dep },
                    0,
                    &bill_rem_before,
                    &bill_order,
                    &mut bills,
                    &bill_dates,
                )?;
            }

            let net_applied = checked_add_i64(
                checked_add_i64(dep_fees, dep_int, "netAppliedCents")?,
                dep_prin,
                "netAppliedCents",
            )?;
            let excess_prin_reported = if is_principal_only {
                dep_prin
            } else if dep_excess_to_prin {
                bill_budget.min(dep_prin)
            } else {
                0
            };
            total_overpayment_cents =
                checked_add_i64(total_overpayment_cents, remaining, "unallocatedOverpaymentCents")?;

            let fees_still_unpaid = sum_unpaid_fees_at(mob_eff, &bills, &bill_dates, &dated_fees)?;
            if dsi_principal == 0
                && set_aside_cents == 0
                && dsi_unpaid_interest <= 0
                && mob_at_end_deferred_int == 0
                && fees_still_unpaid == 0
                && paid_off_date.is_none()
            {
                paid_off_date = Some(mob_eff);
                mob_paid_off_early = true;
                drop_bill_fees_after_payoff(&mut bills, &bill_dates, mob_eff, input.fees_count_toward_delinquency);
            }

            deposit_traces.push(DepositAllocationTrace {
                deposit_id: dep.id.clone(),
                effective_date: mob_eff.to_iso(),
                channel: dep.channel.clone(),
                note: dep.note.clone(),
                gross_amount_cents: dep.amount_cents,
                refunded_cents: refunded_as_of,
                net_applied_cents: net_applied,
                excess_to_principal_cents: excess_prin_reported,
                unallocated_excess_cents: remaining,
                allocated_fees_cents: dep_fees,
                allocated_interest_cents: dep_int,
                allocated_principal_cents: dep_prin,
                loan_principal_before_cents: loan_prin_before,
                loan_principal_after_cents: dsi_principal,
                bills_touched: touched,
                bill_allocations: bill_allocs,
                refunds: active_refunds_as_of,
                active: dep.active && !returned_as_of,
                applied_as_of_snapshot: true,
                held_until_due_date: None,
            });
        }
        // #183: Emit traces for any MOB deposits still parked or future-dated past `snapshot`.
        dep_queue.sort_by_key(|q| (q.orig_eff, q.seq));
        for q in dep_queue {
            if q.dep.is_adhoc_refund {
                continue;
            }
            if q.was_held {
                let net = (q.dep.amount_cents - q.refunded_as_of).max(0);
                if net > 0 {
                    held_early_payments_cents = checked_add_i64(
                        held_early_payments_cents,
                        net,
                        "heldEarlyPaymentsCents",
                    )?;
                }
                deposit_traces.push(DepositAllocationTrace {
                    deposit_id: q.dep.id.clone(),
                    effective_date: q.orig_eff.to_iso(),
                    channel: q.dep.channel.clone(),
                    note: q.dep.note.clone(),
                    gross_amount_cents: q.dep.amount_cents,
                    refunded_cents: q.refunded_as_of,
                    net_applied_cents: 0,
                    excess_to_principal_cents: 0,
                    unallocated_excess_cents: 0,
                    allocated_fees_cents: 0,
                    allocated_interest_cents: 0,
                    allocated_principal_cents: 0,
                    loan_principal_before_cents: dsi_principal,
                    loan_principal_after_cents: dsi_principal,
                    bills_touched: Vec::new(),
                    bill_allocations: Vec::new(),
                    refunds: q.active_refunds_as_of,
                    active: q.dep.active && !q.returned_as_of,
                    applied_as_of_snapshot: net == 0,
                    held_until_due_date: if net > 0 { Some(q.exec_date.to_iso()) } else { None },
                });
            } else {
                let returned_as_of = deposit_returned_as_of(q.dep, snapshot, as_known_on)?;
                let mut active_refunds_as_of: Vec<ServicingRefund> = Vec::new();
                let mut refunded_as_of = 0i64;
                for r in &q.dep.refunds {
                    if !event_known_on(&r.entered_date, as_known_on)? {
                        continue;
                    }
                    if Ymd::parse(&r.effective_date).is_some_and(|d| {
                        d <= snapshot && (r.mode == RefundMode::BackdatedReversal || d <= q.orig_eff)
                    }) {
                        refunded_as_of =
                            checked_add_i64(refunded_as_of, r.amount_cents.max(0), "refundedCents")?;
                        active_refunds_as_of.push(r.clone());
                    }
                }
                deposit_traces.push(DepositAllocationTrace {
                    deposit_id: q.dep.id.clone(),
                    effective_date: q.orig_eff.to_iso(),
                    channel: q.dep.channel.clone(),
                    note: q.dep.note.clone(),
                    gross_amount_cents: q.dep.amount_cents,
                    refunded_cents: refunded_as_of,
                    net_applied_cents: 0,
                    excess_to_principal_cents: 0,
                    unallocated_excess_cents: 0,
                    allocated_fees_cents: 0,
                    allocated_interest_cents: 0,
                    allocated_principal_cents: 0,
                    loan_principal_before_cents: dsi_principal,
                    loan_principal_after_cents: dsi_principal,
                    bills_touched: Vec::new(),
                    bill_allocations: Vec::new(),
                    refunds: active_refunds_as_of,
                    active: q.dep.active && !returned_as_of,
                    applied_as_of_snapshot: false,
                    held_until_due_date: None,
                });
            }
        }

        // Remaining MOB lifecycle events on or before snapshot in strict phase order (#50, #51, #96, #98, #99)
        // #147: Execute remaining MOB forward-dated cash refunds / ad-hoc refunds on or before snapshot.
        loop {
            let next_i = (0..forward_refunds.len())
                .find(|&i| !processed_fwd_refund[i] && forward_refunds[i].eff <= snapshot);
            let Some(ri) = next_i else { break; };
            processed_fwd_refund[ri] = true;
            let rf_ev = &forward_refunds[ri];
            let ref_d = rf_ev.eff;
            mark_later_skip_months(ref_d, &bills, &bill_dates);
            while mob_rf_lc_idx < mob_lifecycle_dates.len() && mob_lifecycle_dates[mob_rf_lc_idx] < ref_d {
                let d = mob_lifecycle_dates[mob_rf_lc_idx];
                mob_rf_lc_idx += 1;
                advance_mob_to(
                    d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                    &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                    &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early,
                    &mut bills, &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                )?;
                apply_mob_int_adjs_up_to(d, &mut mob_int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_bal_mod_history)?;
                while mob_forgive_idx < forgive_events.len()
                    && forgive_events[mob_forgive_idx].0 <= d
                    && !forgive_events[mob_forgive_idx].5
                {
                    let fd = forgive_events[mob_forgive_idx].0;
                    apply_mob_forgiveness_up_to(
                        fd, true, &mut mob_forgive_idx, &mut mob_int_adj_idx, &mut dsi_principal,
                        &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int, &mut mob_at_end_released,
                        &mut set_aside_cents, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                        &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut total_forgiven_cents,
                        &mut paid_off_date, &mut mob_paid_off_early, &mut dated_fees, &mut bills,
                        &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                    )?;
                }
                apply_mob_cap_and_set_aside_up_to(
                    d, false, &mut mob_cap_idx, &mut mob_sa_idx, &mut mob_int_adj_idx, &mut dsi_principal,
                    &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int, &mut mob_at_end_released,
                    &mut set_aside_cents, &mut total_capitalized_principal_cents,
                    &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents,
                    &mut mob_next_bill_idx, &mut mob_last_assessed_date, &mut dsi_bal_mod_idx,
                    &mut mob_bal_mod_history, &mut mob_paid_off_early, &mut dated_fees, &mut bills,
                    &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                )?;
                for (mi, mev) in modify_events.iter().enumerate().skip(modify_idx) {
                    if mev.eff > d {
                        break;
                    }
                    advance_mob_to(
                        d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                        &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                        &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early,
                        &mut bills, &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                    )?;
                    apply_mob_int_adjs_up_to(d, &mut mob_int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_bal_mod_history)?;
                    // #190: Charge pre-modify stub before settling Phase A ahead of a refund, and mark the open bill BY_DAYS.
                    if !modify_settled_cell.borrow()[mi] && d > mob_last_assessed_date && dsi_principal > 0 {
                        let wps = wps_for_bill(mob_last_assessed_date, d, mob_next_bill_idx, &bills, &bill_dates, &period_anchor_days);
                        let pre_stub = compute_mob_partial_stub(
                            mob_last_assessed_date,
                            d,
                            mob_basis(dsi_principal, mob_next_bill_idx, bill_dates.len()),
                            &mob_bal_mod_history,
                            None,
                            wps,
                            Some(&mut accrual_lines),
                            "Monthly-on-balance pre-modify stub",
                        )?;
                        dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, pre_stub, "mobPreModifyStub")?;
                        mob_last_assessed_date = d;
                        if let Some(open) = bills.get(mob_next_bill_idx) {
                            mob_forced_by_days.borrow_mut().insert(open.bill_no);
                        }
                    }
                    settle_modify_phase_a(
                        mi, &mut dsi_principal, &mut dsi_unpaid_interest,
                        Some(&mut mob_at_end_deferred_int), &mut set_aside_cents,
                        &mut total_forgiven_cents, &mut total_capitalized_principal_cents,
                        &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents,
                    )?;
                }
            }
            advance_mob_to(
                ref_d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early,
                &mut bills, &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
            )?;
            for (md, amt) in bal_mod_reopens_mob.borrow_mut().drain(..) {
                if let Some(po_d) = paid_off_date {
                    settled_on_any = settled_on_any.or(Some(po_d));
                    reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                    paid_off_date = None;
                    rebuild_reopened_bills_after_payoff(
                        po_d, md, amt, 0, true, false, active_regular_pmt,
                        input.billing_model, input.convention, input.rounding_mode,
                        use_anchor_for_conv, effective_first_anchor,
                        effective_base_rate_m, &rate_overrides_m, &anchor_schedule.borrow(),
                        &period_anchor_days, &period_freqs_cell.borrow(), &period_sm_pairs_cell.borrow(), active_freq_cell.get(),
                        active_sm_pair, mob_period_by_days, &mut bills, &bill_dates,
                        &mut deposit_traces, &mut bill_reopen_due_floor, &rate_timeline,
                    )?;
                }
            }
            let was_paid_off = mob_paid_off_early
                || (dsi_principal == 0 && set_aside_cents == 0 && dsi_unpaid_interest <= 0);
            let nsc_rf = non_slice_credits_for(&bills);
            sync_bill_payment_slices_to_totals(&mut bills, &mut deposit_traces, &nsc_rf);
            split_bill_lines_like_payments(&mut bills, &mut deposit_traces);
            let due_rem_before_rf: i64 = bills
                .iter()
                .zip(bill_dates.iter())
                .filter(|(_, &(_, d))| d <= ref_d)
                .map(|(b, _)| {
                    let uf = if input.fees_count_toward_delinquency {
                        (b.scheduled_fees_cents - b.paid_fees_cents).max(0)
                    } else {
                        0
                    };
                    (b.remaining_due_cents - uf).max(0)
                })
                .fold(0i64, i64::saturating_add);
            let rf_out = apply_cash_refund_event(
                input,
                ref_d,
                &rf_ev.refund,
                rf_ev.linked_dep_id.as_deref(),
                rf_ev.adhoc_dep,
                was_paid_off,
                dsi_principal,
                &mut total_refunded_cents,
                &mut total_overpayment_cents,
                &mut deposit_traces,
                &mut bills,
                &bill_dates,
                &mut bill_reopen_due_floor,
                &mut dated_fees,
                &mut bill_gap_credits.borrow_mut(),
            )?;
            let (rev_prin, rev_int) = (rf_out.rev_prin, rf_out.rev_int);
            if rev_prin > 0 || rev_int > 0 {
                let po_prev = paid_off_date;
                if was_paid_off && settled_on_any.is_none() {
                    settled_on_any = po_prev.or(Some(ref_d));
                }
                if was_paid_off {
                    reopened_on_any = Some(reopened_on_any.map_or(ref_d, |e| e.max(ref_d)));
                    paid_off_date = None;
                    mob_paid_off_early = false;
                    while mob_next_bill_idx < bill_dates.len() && bill_dates[mob_next_bill_idx].1 <= ref_d {
                        mob_last_assessed_date = bill_dates[mob_next_bill_idx].1;
                        mob_next_bill_idx += 1;
                    }
                    // Keep the period's own start date: `mob_bal_mod_history` splits by days so days before `ref_d` accrue $0 (#153).
                }
                let before_p = dsi_principal;
                let old_ob = mob_open_billed_prin.get();
                dsi_principal = checked_add_i64(dsi_principal, rev_prin, "mobRefundPrin")?;
                dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, rev_int, "mobRefundInt")?;
                if rev_prin > 0 {
                    let new_ob = if mob_due_date_mode {
                        let due_rem_after_rf: i64 = bills
                            .iter()
                            .zip(bill_dates.iter())
                            .filter(|(_, &(_, d))| d <= ref_d)
                            .map(|(b, _)| {
                                let uf = if input.fees_count_toward_delinquency {
                                    (b.scheduled_fees_cents - b.paid_fees_cents).max(0)
                                } else {
                                    0
                                };
                                (b.remaining_due_cents - uf).max(0)
                            })
                            .fold(0i64, i64::saturating_add);
                        let reopened_due_prin = (due_rem_after_rf - due_rem_before_rf - rev_int)
                            .clamp(0, rev_prin);
                        old_ob.saturating_add(reopened_due_prin).min(dsi_principal)
                    } else {
                        old_ob
                    };
                    mob_open_billed_prin.set(new_ob);
                    // Always split by days so zero interest is charged for days before `ref_d` (#147).
                    push_mob_basis_delta(
                        &mut mob_bal_mod_history, ref_d, before_p, dsi_principal, old_ob, new_ob, true, None, 0,
                    );
                }
                while let Some(&(ebi, prev_la, d_ui, d_ae, d_ob, ln_start, ln_end, c_i, s_i, f_i)) =
                    mob_early_assessed.last()
                {
                    if mob_next_bill_idx == ebi + 1
                        && bill_dates[ebi].1 > ref_d
                        && bills[ebi].total_paid_cents == 0
                        && !mob_paid_off_early
                        && mob_cap_idx == c_i
                        && mob_sa_idx == s_i
                        && mob_forgive_idx == f_i
                    {
                        mob_early_assessed.pop();
                        mob_next_bill_idx = ebi;
                        mob_last_assessed_date = prev_la;
                        dsi_unpaid_interest = dsi_unpaid_interest.saturating_sub(d_ui);
                        mob_at_end_deferred_int = mob_at_end_deferred_int.saturating_sub(d_ae);
                        mob_open_billed_prin.set(mob_open_billed_prin.get().saturating_sub(d_ob).max(0));
                        if ln_end > ln_start && accrual_lines.len() >= ln_end {
                            accrual_lines.drain(ln_start..ln_end);
                        }
                    } else {
                        break;
                    }
                }
                if was_paid_off {
                    rebuild_reopened_bills_after_payoff(
                        po_prev.unwrap_or(ref_d), ref_d, rev_prin, rev_int, false,
                        paid_ahead_for_refund(rf_ev.linked_dep_id.as_deref()), active_regular_pmt,
                        input.billing_model, input.convention, input.rounding_mode,
                        use_anchor_for_conv, effective_first_anchor,
                        effective_base_rate_m, &rate_overrides_m, &anchor_schedule.borrow(),
                        &period_anchor_days, &period_freqs_cell.borrow(), &period_sm_pairs_cell.borrow(), active_freq_cell.get(),
                        active_sm_pair, mob_period_by_days, &mut bills, &bill_dates,
                        &mut deposit_traces, &mut bill_reopen_due_floor, &rate_timeline,
                    )?;
                }
            }
        }
        while mob_lc_idx < mob_lifecycle_dates.len() && mob_lifecycle_dates[mob_lc_idx] <= snapshot {
            let d = mob_lifecycle_dates[mob_lc_idx];
            mob_lc_idx += 1;
            run_mob_lifecycle_day!(d);
        }

        // Advance remaining due dates and balance modifications up to snapshot
        let mob_pre_snap_ctx = LiveRecalcContext {
            real_principal: dsi_principal,
            interest_to: Some((mob_last_assessed_date, dsi_unpaid_interest, mob_at_end_deferred_int)),
            bal_mods_applied: dsi_bal_mod_idx,
            cur_set_aside: set_aside_cents,
            future_unpaid_dated_fees: 0,
            future_opening_int: 0,
            future_int_credit: 0,
            dsi_carry: None,
        };
        let mob_pre_bm = dsi_bal_mod_idx;
        let mob_pre_ia = mob_int_adj_idx;
        let mob_pre_ni = mob_next_bill_idx;
        advance_mob_to(
            snapshot,
            &mut dsi_principal,
            &mut dsi_unpaid_interest,
            &mut mob_at_end_deferred_int,
            &mut mob_at_end_released,
            &mut mob_next_bill_idx,
            &mut mob_last_assessed_date,
            &mut dsi_bal_mod_idx,
            &mut mob_bal_mod_history,
            &mut mob_paid_off_early,
            &mut bills,
            &bill_dates,
            &period_anchor_days,
            &is_io_bill,
            &mut accrual_lines,
        )?;
        apply_mob_int_adjs_up_to(
            snapshot,
            &mut mob_int_adj_idx,
            &mut dsi_principal,
            &mut dsi_unpaid_interest,
            &mut mob_bal_mod_history,
        )?;
        for (md, amt) in bal_mod_reopens_mob.borrow_mut().drain(..) {
            if let Some(po_d) = paid_off_date {
                settled_on_any = settled_on_any.or(Some(po_d));
                reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                paid_off_date = None;
                rebuild_reopened_bills_after_payoff(
                    po_d, md, amt, 0, true, false, active_regular_pmt,
                    input.billing_model, input.convention, input.rounding_mode,
                    use_anchor_for_conv, effective_first_anchor,
                    effective_base_rate_m, &rate_overrides_m, &anchor_schedule.borrow(),
                    &period_anchor_days, &period_freqs_cell.borrow(), &period_sm_pairs_cell.borrow(), active_freq_cell.get(),
                    active_sm_pair, mob_period_by_days, &mut bills, &bill_dates,
                    &mut deposit_traces, &mut bill_reopen_due_floor, &rate_timeline,
                )?;
            }
        }
        let mob_end_ctx = if dsi_bal_mod_idx == mob_pre_bm
            && mob_int_adj_idx == mob_pre_ia
            && mob_next_bill_idx == mob_pre_ni
        {
            mob_pre_snap_ctx
        } else {
            LiveRecalcContext {
                real_principal: dsi_principal,
                interest_to: Some((mob_last_assessed_date, dsi_unpaid_interest, mob_at_end_deferred_int)),
                bal_mods_applied: dsi_bal_mod_idx,
                cur_set_aside: set_aside_cents,
                future_unpaid_dated_fees: 0,
                future_opening_int: 0,
                future_int_credit: 0,
                dsi_carry: None,
            }
        };
        *principal_moves.borrow_mut() = mob_bal_mod_history
            .iter()
            .filter(|m| m.2)
            .map(|m| (m.0, m.1))
            .collect();
        take_advance_payment(snapshot, &mut active_regular_pmt);
        closing_regular_pmt = active_regular_pmt;
        apply_live_recalc_up_to(
            last_bill_date, false, &mut live_recalc_idx, &mut live_recalc_occurred, &mut active_regular_pmt,
            mob_end_ctx, &mut bills, &bill_dates, &mut deferred_carried_after,
            &mut next_bill_carried_after, &mut at_end_carried_after,
            &period_anchor_days, &is_io_bill,
        )?;
        // Issue #97 & #131: Update future unassessed MOB interest-only bills to reflect current principal & IO rules
        if active_io_periods > 0 {
            for bi in mob_next_bill_idx..bills.len() {
                if !is_io_bill.get(bi).copied().unwrap_or(false) {
                    continue;
                }
                let p_start = Ymd::parse(&bills[bi].period_start).unwrap_or(mob_last_assessed_date);
                let p_due = bill_dates[bi].1;
                let p_anc = period_anchor_days.get(bi).copied().unwrap_or(effective_first_anchor);
                let (has_mid_split, r_m, _) = mob_period_rate_plan(
                    &rate_timeline,
                    &rate_overrides_m,
                    effective_base_rate_m,
                    p_start,
                    p_due,
                    mob_period_by_days,
                    None,
                );
                let p_freq = period_freqs_cell.borrow().get(bi).copied().unwrap_or(active_freq_cell.get());
                let is_whole_std = p_freq.is_whole_period(
                    p_start,
                    p_due,
                    p_anc,
                    period_sm_pairs_cell.borrow().get(bi).copied().unwrap_or(active_sm_pair),
                );
                let mut net_split_days: Vec<(Ymd, i64)> = Vec::new();
                for &(d, a, split) in mob_bal_mod_history.iter() {
                    if split && a != 0 && d > p_start && d < p_due {
                        if let Some(ex) = net_split_days.iter_mut().find(|(ed, _)| *ed == d) {
                            ex.1 = ex.1.saturating_add(a);
                        } else {
                            net_split_days.push((d, a));
                        }
                    }
                }
                let has_split_bal = net_split_days.iter().any(|&(_, a)| a != 0);
                let has_opening_split = opening_mob_split.is_some() && p_start == opening_mob_anchor;
                let mi = if dsi_principal <= 0 {
                    0
                } else if has_mid_split
                    || (mob_period_by_days && !is_whole_std)
                    || has_split_bal
                    || has_opening_split
                    || mob_forced_by_days.borrow().contains(&bills[bi].bill_no)
                {
                    let wps = wps_for_bill(p_start, p_due, bi, &bills, &bill_dates, &period_anchor_days);
                    compute_mob_partial_stub(
                        p_start,
                        p_due,
                        dsi_principal,
                        &mob_bal_mod_history,
                        (!is_whole_std && !mob_forced_by_days.borrow().contains(&bills[bi].bill_no))
                            .then_some(p_freq.periods_per_year_u32()),
                        wps,
                        None,
                        "",
                    )?
                } else {
                    let num = (dsi_principal as i128) * (r_m as i128);
                    let den = (ppy_u32 as i128) * 1_000_000i128;
                    i128_to_i64_checked(round_rational(num, den, input.rounding_mode), "mobFutureIoInt")?
                };
                if let Some(own) = skipped_month_int.borrow_mut().get_mut(bi) {
                    *own = mi;
                }
                let no = bills[bi].bill_no;
                if skipped_set.borrow().contains(&no) || io_closed.borrow().contains(&no) {
                    continue;
                }
                let (asked, _) = io_asks(bi, &bills, &is_io_bill);
                let b = &mut bills[bi];
                // #194: `dsi_principal` already has advances up to now in it.
                b.balance_mod_cents = 0;
                b.opening_balance_cents = dsi_principal;
                b.closing_balance_cents = dsi_principal;
                b.scheduled_interest_cents = asked;
                b.scheduled_principal_cents = 0;
                let td = if input.fees_count_toward_delinquency {
                    checked_add_i64(asked, b.scheduled_fees_cents, "mobFutureIoTotal")?
                } else {
                    asked
                };
                b.total_due_cents = td;
                b.remaining_due_cents = (td - b.total_paid_cents).max(0);
            }
            let nsc_mob_end = non_slice_credits_for(&bills);
            rebalance_io_bills(
                &mut bills,
                &is_io_bill,
                0,
                allow_io_pull_back,
                input.fees_count_toward_delinquency,
                fees_last_outside_io,
                &nsc_mob_end,
            );
        }

        // Capture billed unpaid interest BEFORE adding snapshot partial-month stub (for clean closingSnapshot handoff, #52, #117)
        if let Some(hook) = late_fee_hook {
            flush_late_fee_cutoffs(
                None,
                hook,
                &bills,
                &bill_dates,
                dsi_principal,
                &mut dated_fees,
                false,
            )?;
        }
        if let Some((range_through, out_slot)) = payoff_out.as_mut() {
            if held_early_payments_cents == 0 {
                let span = snapshot.days_between(*range_through);
                let mut pr_days = Vec::with_capacity((span + 1) as usize);
                let mut pr_prin = dsi_principal;
                let mut pr_ui = dsi_unpaid_interest;
                let mut pr_ae = mob_at_end_deferred_int;
                let mut pr_ae_rel = mob_at_end_released;
                let mut pr_next_bi = mob_next_bill_idx;
                let mut pr_last_ass = mob_last_assessed_date;
                let mut pr_bm = dsi_bal_mod_idx;
                let mut pr_mh = mob_bal_mod_history.clone();
                let mut pr_bills = bills.clone();
                let mut pr_paid_early = mob_paid_off_early;
                let saved_smi = skipped_month_int.borrow().clone();
                let saved_ob_range = mob_open_billed_prin.get();
                let mut pr_lines = Vec::new();
                for offset in 0..=span {
                    let d = snapshot.add_days(offset);
                    if !pr_paid_early {
                        pr_lines.clear();
                        advance_mob_to(
                            d, &mut pr_prin, &mut pr_ui, &mut pr_ae, &mut pr_ae_rel,
                            &mut pr_next_bi, &mut pr_last_ass, &mut pr_bm, &mut pr_mh,
                            &mut pr_paid_early, &mut pr_bills, &bill_dates,
                            &period_anchor_days, &is_io_bill, &mut pr_lines,
                        )?;
                    }
                    let mut ui_d = pr_ui;
                    if !pr_paid_early && pr_prin > 0 && d > pr_last_ass {
                        let has_up = pr_next_bi < bill_dates.len()
                            && d < bill_dates[pr_next_bi].1
                            && !mob_forced_by_days.borrow().contains(&pr_bills[pr_next_bi].bill_no);
                        let wps = wps_for_bill(pr_last_ass, d, pr_next_bi, &pr_bills, &bill_dates, &period_anchor_days);
                        let stub = compute_mob_partial_stub(
                            pr_last_ass,
                            d,
                            mob_basis(pr_prin, pr_next_bi, bill_dates.len()),
                            &pr_mh,
                            has_up.then(|| mob_period_ppy_at(pr_next_bi)),
                            wps,
                            None,
                            "",
                        )?;
                        ui_d = checked_add_i64(ui_d, stub, "mobPayoffStubCents")?;
                    }
                    if pr_ae > 0 {
                        ui_d = checked_add_i64(ui_d, pr_ae, "mobPayoffAtEndCents")?;
                    }
                    let excess_cr = (-ui_d).max(0).min(pr_prin);
                    let eff_i = ui_d.max(0);
                    let fees_d = sum_unpaid_fees_at(d, &pr_bills, &bill_dates, &dated_fees)?;
                    let po = checked_add_i64(
                        checked_add_i64(pr_prin - excess_cr, eff_i, "payoffQuoteCents")?,
                        fees_d,
                        "payoffQuoteCents",
                    )?;
                    pr_days.push(PayoffScheduleDay {
                        date: d.to_iso(),
                        remaining_principal_cents: pr_prin,
                        accrued_interest_cents: eff_i,
                        unpaid_fees_cents: fees_d,
                        payoff_quote_cents: po,
                    });
                }
                mob_open_billed_prin.set(saved_ob_range);
                *skipped_month_int.borrow_mut() = saved_smi;
                **out_slot = Some(pr_days);
            }
        }
        mob_closing_last_assessed = Some(mob_last_assessed_date);
        let mut mob_cb_unpaid = dsi_unpaid_interest;
        let last_billed_mob = bill_dates
            .iter()
            .enumerate()
            .rev()
            .find(|(_, &(_, d))| d <= snapshot)
            .map(|(i, _)| i);
        let next_mob_idx = last_billed_mob.map_or(0, |i| i + 1);
        let raw_nb_mob = last_billed_mob.map_or(opening_next_bill_int, |li| {
            let is_io = |i: usize| is_io_bill.get(i).copied().unwrap_or(false);
            if is_io(li) && is_io(li + 1) {
                io_asks(li, &bills, &is_io_bill).1.max(0)
            } else {
                next_bill_carried_after.get(li).copied().unwrap_or(0)
            }
        });
        let next_mob_is_open = bill_dates
            .get(next_mob_idx)
            .is_none_or(|&(_, d)| d > mob_last_assessed_date || bills[next_mob_idx].remaining_due_cents > 0);
        if raw_nb_mob > 0 && next_mob_is_open {
            mob_cb_unpaid = checked_sub_i64(mob_cb_unpaid, raw_nb_mob, "mobClosingUnpaidInterestCents")?;
            closing_next_bill_int = raw_nb_mob;
        }
        mob_closing_billed_unpaid_interest = mob_cb_unpaid;
        mob_closing_open_billed_prin = if mob_due_date_mode && !mob_paid_off_early {
            mob_open_billed_prin.get().min(dsi_principal)
        } else {
            0
        };

        // Rule 5: Partial-month payoff accrual (or unused-day payoff credit, #74) from last assessed due date to snapshot (#37, #56, #74, #76)
        if !mob_paid_off_early && dsi_principal > 0 {
            if snapshot > mob_last_assessed_date {
                let has_upcoming_bill = mob_next_bill_idx < bill_dates.len()
                    && snapshot < bill_dates[mob_next_bill_idx].1
                    && !mob_forced_by_days.borrow().contains(&bills[mob_next_bill_idx].bill_no);
                let stub = compute_mob_partial_stub_with_split(
                    mob_last_assessed_date,
                    snapshot,
                    mob_basis(dsi_principal, mob_next_bill_idx, bill_dates.len()),
                    &mob_bal_mod_history,
                    has_upcoming_bill.then(|| mob_period_ppy_at(mob_next_bill_idx)),
                    None,
                    Some(&mut accrual_lines),
                    "Monthly-on-balance partial-month payoff accrual",
                    Some(&mut mob_closing_split),
                )?;
                if mob_closing_split.is_some()
                    && mob_next_bill_idx < bill_dates.len()
                    && snapshot < bill_dates[mob_next_bill_idx].1
                {
                    let wps_complete = wps_for_bill(
                        mob_last_assessed_date,
                        bill_dates[mob_next_bill_idx].1,
                        mob_next_bill_idx,
                        &bills,
                        &bill_dates,
                        &period_anchor_days,
                    );
                    if wps_complete.is_some() {
                        compute_mob_partial_stub_with_split(
                            mob_last_assessed_date,
                            snapshot,
                            mob_basis(dsi_principal, mob_next_bill_idx, bill_dates.len()),
                            &mob_bal_mod_history,
                            None,
                            wps_complete,
                            None,
                            "",
                            Some(&mut mob_closing_split_wps),
                        )?;
                    }
                }
                mob_closing_stub_interest = stub;
                dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, stub, "mobPayoffStubCents")?;
            } else if input.credit_unused_days_on_payoff && snapshot < mob_last_assessed_date {
                let credit = compute_mob_partial_stub(
                    snapshot,
                    mob_last_assessed_date,
                    dsi_principal,
                    &mob_bal_mod_history,
                    None,
                    None,
                    Some(&mut accrual_lines),
                    "Monthly-on-balance unused-day payoff credit",
                )?;
                unused_interest_credit_cents = checked_add_i64(
                    unused_interest_credit_cents,
                    credit,
                    "unusedInterestCreditCents",
                )?;
            }
        }
        if mob_at_end_deferred_int > 0 {
            closing_at_end_int = mob_at_end_deferred_int;
            closing_at_end_int_for_snap = mob_at_end_deferred_int;
            dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, mob_at_end_deferred_int, "mobPayoffAtEndCents")?;
        }
        if dsi_principal > 0 || set_aside_cents > 0 {
            paid_off_date = None;
        }
    } else {
        // AMORTIZED (scheduled-interest) model with:
        // - Chronological running_loan_principal across balance mods (#31)
        // - Payment-date LIFO / EQUAL_DISTRIBUTION / convertExcessToPrincipal (#29, #31)
        // - Payment-date early payoff & near-payoff settlement (#30, #49)
        // - Vertical ALL_DUE_BILLS waterfall & principal-only applyTo (#36)
        // - Dated fees (#33, #48), forgiveness & interest adjustments (#40, #50), chronological RE_AGE (#51)
        let mut running_loan_principal = initial_balance;
        let mut am_mod_idx = 0usize;
        let mut am_forgive_idx = 0usize;
        let mut am_int_adj_idx = 0usize;
        let mut total_paid_prin_running = 0i64;
        // Positive = credit reducing future interest (from FORGIVE or negative interestAdjustments);
        // Negative = extra debit owed (handled via amort_opening_int_remaining)
        let mut amort_unapplied_int_credit = if amort_opening_int_remaining < 0 {
            let c = -amort_opening_int_remaining;
            amort_opening_int_remaining = 0;
            c
        } else {
            0i64
        };
        // Interest pushed out of an AMORTIZED bill when a dated fee takes cash from it (#119.2).
        let mut amort_fee_pushed_int = 0i64;
        // Interest previously paid on an IO bill that moved onto principal (or overflowed) after the IO bill dropped (#119.3).
        let mut amort_io_overpaid_credit = 0i64;
        let mut amort_prin_timeline: Vec<(Ymd, i64)> = vec![(schedule_start, initial_balance)];
        let mut amort_post_near_payoff: Option<(Ymd, i64, i64)> = None;
        // The part of `np_int` that waits for the end of the loan (`AT_END`, #128).
        let mut amort_np_waiting = 0i64;
        // Helper to apply a balance modification to `amort_post_near_payoff`, accruing any existing principal up to `md`.
        let apply_bal_mod_to_amort_np = |md: Ymd,
                                         amt: i64,
                                         post_np: &mut Option<(Ymd, i64, i64)>,
                                         lines: &mut Vec<AccrualStretchLine>|
         -> Result<(), String> {
            if let Some((np_d, np_prin, np_int)) = post_np.as_mut() {
                if md > *np_d && *np_prin > 0 {
                    let (acc, _) = accrue_across_rates_and_anchors(
                        *np_prin,
                        *np_d,
                        md,
                        effective_base_rate_m,
                        &rate_overrides_m,
                        input.convention,
                        input.rounding_mode,
                        Some(effective_first_anchor),
                        &anchor_schedule.borrow(),
                        ppy_u32,
                        Some(lines),
                        Some("Amortized post-near-payoff accrual"),
                    )?;
                    *np_int = checked_add_i64(*np_int, acc, "amortNpInt")?;
                }
                if md > *np_d {
                    *np_d = md;
                }
                *np_prin = checked_add_i64(*np_prin, amt, "amortNpPrin")?.max(0);
            }
            Ok(())
        };

        let apply_amort_int_adjs_up_to = |up_to: Ymd,
                                          a_idx: &mut usize,
                                          open_int_rem: &mut i64,
                                          int_credit: &mut i64,
                                          running_prin: &mut i64,
                                          int_credit_to_prin: &mut i64,
                                          post_np: &mut Option<(Ymd, i64, i64)>,
                                          total_paid_prin_r: i64,
                                          fee_pushed_int: i64,
                                          io_credit: i64,
                                          forg_prin: i64,
                                          sa_cents: i64,
                                          tot_cap_prin: i64,
                                          tot_sa_prin: i64,
                                          bills_ref: &[ServicingBill],
                                          bd_list: &[(Ymd, Ymd)],
                                          dc_list: &[i64],
                                          nb_list: &[i64],
                                          ae_list: &[i64],
                                          df_list: &[DatedFeeState],
                                          io_flags: &[bool],
                                          prin_tl: &[(Ymd, i64)]|
         -> Result<(), String> {
            while *a_idx < parsed_int_adjs.len() && parsed_int_adjs[*a_idx].0 <= up_to {
                let (adj_d, _, adj) = parsed_int_adjs[*a_idx];
                *a_idx += 1;
                if let Some((_, np_prin, np_int)) = post_np.as_mut() {
                    *np_int = checked_add_i64(*np_int, adj.amount_cents, "amortIntAdjCents")?;
                    if input.interest_adjustment_credit_to_principal && *np_int < 0 {
                        let spill = (-*np_int).min(*np_prin);
                        *np_prin -= spill;
                        *running_prin = *np_prin;
                        *np_int += spill;
                    }
                } else if adj.amount_cents < 0 {
                    let credit = -adj.amount_cents;
                    if input.interest_adjustment_credit_to_principal {
                        // #156: Apply negative interest adjustment to open interest owed on `adj_d` first,
                        // then spill any excess onto principal via `int_credit_to_prin` + `amort_refund_moves`
                        // (so `compute_amortized_payoff_as_of` and stub accrual both honor it!).
                        let q_before = compute_amortized_payoff_as_of(
                            &waived_skip_intervals.borrow(),
                            adj_d,
                            schedule_start,
                            opening_charged_through_cell.get(),
                            opening_stub_opt,
                            opening_split_opt,
            &opening_prepaid_periods.borrow(),
                            initial_balance,
                            *open_int_rem,
                            fee_pushed_int,
                            io_credit,
                            &bal_mods_as_of_snapshot,
                            total_paid_prin_r,
                            forg_prin,
                            *int_credit_to_prin,
                            sa_cents,
                            tot_cap_prin,
                            tot_sa_prin,
                            *int_credit,
                            &principal_moves.borrow(),
                            &amort_refund_moves.borrow(),
                            bills_ref,
                            bd_list,
                            dc_list,
                            nb_list,
                            ae_list,
                            opening_deferred_int_cell.get(),
                            opening_next_bill_int,
                            opening_at_end_int,
                            df_list,
                            effective_base_rate_m,
                            &rate_overrides_m,
                            input.convention,
                            input.rounding_mode,
                            effective_anchor_opt,
                            &anchor_schedule.borrow(),
                            ppy_u32,
                            io_flags,
                            prin_tl,
                            None,
                        )?;
                        let to_int = credit.min(q_before.total_unpaid_interest);
                        let off_open = to_int.min(*open_int_rem);
                        *open_int_rem -= off_open;
                        *int_credit = checked_add_i64(*int_credit, to_int - off_open, "amortIntCredit")?;
                        let rem_credit = credit - to_int;
                        if rem_credit > 0 {
                            let spill = rem_credit.min(q_before.real_rem_prin.min(*running_prin));
                            if spill > 0 {
                                *running_prin -= spill;
                                *int_credit_to_prin =
                                    checked_add_i64(*int_credit_to_prin, spill, "amortIntCreditToPrin")?;
                                amort_refund_moves.borrow_mut().push((adj_d, -spill));
                                amort_int_credit_spilled_dates.borrow_mut().insert(adj_d);
                            }
                            let leftover = rem_credit - spill;
                            if leftover > 0 {
                                *int_credit = checked_add_i64(*int_credit, leftover, "amortIntCredit")?;
                            }
                        }
                    } else {
                        let off_open = credit.min(*open_int_rem);
                        *open_int_rem -= off_open;
                        let rem_credit = credit - off_open;
                        if rem_credit > 0 {
                            *int_credit = checked_add_i64(*int_credit, rem_credit, "amortIntCredit")?;
                        }
                    }
                } else if adj.amount_cents > 0 {
                    let off_credit = adj.amount_cents.min(*int_credit);
                    *int_credit -= off_credit;
                    *open_int_rem = checked_add_i64(*open_int_rem, adj.amount_cents - off_credit, "amortOpenInt")?;
                }
            }
            Ok(())
        };

        let apply_amort_forgive_up_to = |up_to: Ymd,
                                         skip_rem_on_cutoff: bool,
                                         f_idx: &mut usize,
                                         a_idx: &mut usize,
                                         running_prin: &mut i64,
                                         total_paid_prin_r: i64,
                                         open_int_rem: &mut i64,
                                         fee_pushed_int: &mut i64,
                                         io_credit: &mut i64,
                                         forg_prin: &mut i64,
                                         forg_int: &mut i64,
                                         int_credit_to_prin: &mut i64,
                                         sa_cents: &mut i64,
                                         tot_cap_prin: &mut i64,
                                         tot_sa_prin: &mut i64,
                                         int_credit: &mut i64,
                                         tot_forg: &mut i64,
                                         am_paid: &mut bool,
                                         po_date: &mut Option<Ymd>,
                                         post_np: &mut Option<(Ymd, i64, i64)>,
                                         bills_ref: &mut [ServicingBill],
                                         bd_list: &[(Ymd, Ymd)],
                                         dc_list: &[i64],
                                         nb_list: &[i64],
                                         ae_list: &[i64],
                                         io_flags: &[bool],
                                         prin_tl: &[(Ymd, i64)],
                                         df_list: &mut [DatedFeeState]|
         -> Result<(), String> {
            while *f_idx < forgive_events.len()
                && (forgive_events[*f_idx].0 < up_to
                    || (forgive_events[*f_idx].0 == up_to
                        && (!skip_rem_on_cutoff || !forgive_events[*f_idx].5)))
            {
                let (fd, _, fp, fi, ff, f_rem) = forgive_events[*f_idx];
                *f_idx += 1;
                if *am_paid {
                    continue;
                }
                apply_amort_int_adjs_up_to(
                    fd, a_idx, open_int_rem, int_credit, running_prin, int_credit_to_prin, post_np,
                    total_paid_prin_r, *fee_pushed_int, *io_credit, *forg_prin, *sa_cents,
                    *tot_cap_prin, *tot_sa_prin, bills_ref, bd_list, dc_list, nb_list, ae_list,
                    df_list, io_flags, prin_tl,
                )?;
                if f_rem {
                    let (q_prin, q_int, q_total) = if let Some((np_d, np_p, np_i)) = *post_np {
                        let stub = if fd > np_d && np_p > 0 {
                            accrue_across_rates_and_anchors(
                                np_p,
                                np_d,
                                fd,
                                effective_base_rate_m,
                                &rate_overrides_m,
                                input.convention,
                                input.rounding_mode,
                                Some(effective_first_anchor),
                                &anchor_schedule.borrow(),
                                ppy_u32,
                                None,
                                None,
                            )?
                            .0
                        } else {
                            0
                        };
                        let ui = checked_add_i64(np_i, stub, "forgivenInterest")?.max(0);
                        let mut uf = 0i64;
                        for df in df_list.iter() {
                            if df.effective_date <= fd && df.waived_date.is_none_or(|w| fd < w) {
                                uf = checked_add_i64(uf, (df.amount_cents - df.paid_cents).max(0), "forgivenFees")?;
                            }
                        }
                        (np_p, ui, checked_add_i64(checked_add_i64(np_p, ui, "tf")?, uf, "tf")?)
                    } else {
                        let q = compute_amortized_payoff_as_of(
                            &waived_skip_intervals.borrow(),
                            fd,
                            schedule_start,
                            opening_charged_through_cell.get(),
                            opening_stub_opt,
                            opening_split_opt,
            &opening_prepaid_periods.borrow(),
                            initial_balance,
                            *open_int_rem,
                            *fee_pushed_int,
                            *io_credit,
                            &bal_mods_as_of_snapshot,
                            total_paid_prin_r,
                            *forg_prin,
                            *int_credit_to_prin,
                            *sa_cents,
                            *tot_cap_prin,
                            *tot_sa_prin,
                            *int_credit,
                            &principal_moves.borrow(),
                            &amort_refund_moves.borrow(),
                            bills_ref,
                            bd_list,
                            dc_list,
                            nb_list,
                            ae_list,
                            opening_deferred_int_cell.get(),
                            opening_next_bill_int,
                            opening_at_end_int,
                            df_list,
                            effective_base_rate_m,
                            &rate_overrides_m,
                            input.convention,
                            input.rounding_mode,
                            effective_anchor_opt,
                            &anchor_schedule.borrow(),
                            ppy_u32,
                            &[],
                            &[],
                            None,
                        )?;
                        (q.real_rem_prin, q.total_unpaid_interest, q.payoff_total)
                    };
                    *forg_prin = checked_add_i64(*forg_prin, q_prin, "forgivenPrincipal")?;
                    *forg_int = checked_add_i64(*forg_int, q_int, "forgivenInterest")?;
                    *tot_forg = checked_add_i64(*tot_forg, q_total, "totalForgivenCents")?;
                    *running_prin = 0;
                    *sa_cents = 0;
                    *open_int_rem = 0;
                    *fee_pushed_int = 0;
                    *io_credit = 0;
                    *int_credit = 0;
                    *post_np = Some((fd, 0, 0));
                    for df in df_list.iter_mut() {
                        if df.effective_date <= fd && df.waived_date.is_none_or(|w| fd < w) {
                            df.waived_date = Some(fd);
                        }
                    }
                    drop_bill_fees_after_payoff(bills_ref, bd_list, fd, input.fees_count_toward_delinquency);
                    mark_due_bills_paid_through(bills_ref, bd_list, fd);
                    *am_paid = true;
                    *po_date = Some(fd);
                } else {
                    let df_p = fp.min(*running_prin);
                    *running_prin = (*running_prin - df_p).max(0);
                    if df_p > 0 {
                        principal_moves.borrow_mut().push((fd, -df_p));
                    }
                    *forg_prin = checked_add_i64(*forg_prin, df_p, "forgivenPrincipal")?;
                    *forg_int = checked_add_i64(*forg_int, fi, "forgivenInterest")?;
                    if let Some((_, np_prin, np_int)) = post_np.as_mut() {
                        *np_prin = (*np_prin - df_p).max(0);
                        *np_int = checked_sub_i64(*np_int, fi, "amortNpInt")?;
                    } else if fi > 0 {
                        let off_open = fi.min(*open_int_rem);
                        *open_int_rem -= off_open;
                        let off_pushed = (fi - off_open).min(*fee_pushed_int);
                        *fee_pushed_int -= off_pushed;
                        let mut rem_fi = fi - off_open - off_pushed;
                        // An interest-only bill asks for interest only, so a missed one goes down by what is forgiven (#132).
                        let io_len = io_end.get().saturating_sub(onboarding_unpaid_count);
                        for (b, &(_, due_y)) in bills_ref
                            .iter_mut()
                            .zip(bd_list.iter())
                            .skip(onboarding_unpaid_count)
                            .take(io_len)
                        {
                            if rem_fi <= 0 || due_y > fd {
                                break;
                            }
                            let take = rem_fi
                                .min((b.scheduled_interest_cents - b.paid_interest_cents).max(0))
                                .min(b.remaining_due_cents);
                            if take > 0 {
                                b.scheduled_interest_cents -= take;
                                b.total_due_cents -= take;
                                b.remaining_due_cents -= take;
                                if b.remaining_due_cents == 0 {
                                    b.days_past_due = 0;
                                    b.status = "PAID".into();
                                }
                                *io_taken_off.borrow_mut().entry(b.bill_no).or_insert(0) += take;
                                rem_fi -= take;
                            }
                        }
                        if rem_fi > 0 {
                            *int_credit = checked_add_i64(*int_credit, rem_fi, "amortIntCredit")?;
                        }
                    }
                    let actual_ff = consume_dated_fees_up_to(df_list, fd, ff);
                    *tot_forg = checked_add_i64(*tot_forg, df_p + fi + actual_ff, "totalForgivenCents")?;
                }
            }
            Ok(())
        };

        let mut am_cap_idx = 0usize;
        let mut am_sa_idx = 0usize;
        let apply_amort_cap_and_set_aside_up_to = |cutoff: Ymd,
                                                   strict_before: bool,
                                                   c_idx: &mut usize,
                                                   s_idx: &mut usize,
                                                   running_prin: &mut i64,
                                                   open_int_rem: &mut i64,
                                                   fee_pushed_int: &mut i64,
                                                   sa_cents: &mut i64,
                                                   tot_cap_prin: &mut i64,
                                                   tot_sa_prin: &mut i64,
                                                   tot_sa_int: &mut i64,
                                                   b_list: &mut [ServicingBill],
                                                   bd_list: &[(Ymd, Ymd)],
                                                   df_list: &mut [DatedFeeState]|
         -> Result<(), String> {
            while *c_idx < add_to_principal_events.len()
                && (if strict_before {
                    add_to_principal_events[*c_idx].eff < cutoff
                } else {
                    add_to_principal_events[*c_idx].eff <= cutoff
                })
            {
                let ev = add_to_principal_events[*c_idx].clone();
                *c_idx += 1;
                let mut added_p = 0i64;
                if let Some(amt) = ev.interest {
                    let mut rem_i = match amt {
                        AddToPrincipalAmount::All => i64::MAX,
                        AddToPrincipalAmount::Cents(c) => c,
                    };
                    let take_open = rem_i.min((*open_int_rem).max(0));
                    *open_int_rem -= take_open;
                    rem_i -= take_open;
                    let take_pushed = rem_i.min((*fee_pushed_int).max(0));
                    *fee_pushed_int -= take_pushed;
                    rem_i -= take_pushed;
                    added_p = checked_add_i64(added_p, take_open + take_pushed, "amortCapInt")?;
                    let taken_cap = reduce_past_due_bill_interest_fifo(
                        b_list,
                        bd_list,
                        ev.eff,
                        rem_i,
                        false,
                        None,
                        &mut io_taken_off.borrow_mut(),
                    );
                    added_p = checked_add_i64(added_p, taken_cap, "amortCapInt")?;
                }
                if let Some(f_amt) = ev.fees {
                    let max_f = match f_amt {
                        AddToPrincipalAmount::All => i64::MAX,
                        AddToPrincipalAmount::Cents(c) => c,
                    };
                    let take_f = consume_dated_fees_up_to(df_list, ev.eff, max_f);
                    added_p = checked_add_i64(added_p, take_f, "amortCapFees")?;
                }
                if added_p > 0 {
                    *running_prin = checked_add_i64(*running_prin, added_p, "runningLoanPrincipalCents")?;
                    *tot_cap_prin = checked_add_i64(*tot_cap_prin, added_p, "totalCapitalizedPrincipal")?;
                    principal_moves.borrow_mut().push((ev.eff, added_p));
                }
            }
            while *s_idx < set_aside_events.len()
                && (if strict_before {
                    set_aside_events[*s_idx].eff < cutoff
                } else {
                    set_aside_events[*s_idx].eff <= cutoff
                })
            {
                let ev = set_aside_events[*s_idx].clone();
                *s_idx += 1;
                let sa_p = ev.principal_cents.min(*running_prin);
                if sa_p > 0 {
                    *running_prin -= sa_p;
                    principal_moves.borrow_mut().push((ev.eff, -sa_p));
                    *sa_cents = checked_add_i64(*sa_cents, sa_p, "setAsideCents")?;
                    *tot_sa_prin = checked_add_i64(*tot_sa_prin, sa_p, "totalSetAsideFromPrin")?;
                }
                let rem_si = ev.interest_cents;
                if rem_si > 0 {
                    let take_open = rem_si.min((*open_int_rem).max(0));
                    *open_int_rem -= take_open;
                    let take_pushed = (rem_si - take_open).min((*fee_pushed_int).max(0));
                    *fee_pushed_int -= take_pushed;
                    let mut taken_si = take_open + take_pushed;
                    let left_si = rem_si - taken_si;
                    // Then the unpaid interest of the bills already due, as in `ADD_TO_PRINCIPAL` (#132).
                    let taken_b = reduce_past_due_bill_interest_fifo(
                        b_list,
                        bd_list,
                        ev.eff,
                        left_si,
                        true,
                        Some((onboarding_unpaid_count, io_end.get())),
                        &mut io_taken_off.borrow_mut(),
                    );
                    taken_si = checked_add_i64(taken_si, taken_b, "setAsideInt")?;
                    *sa_cents = checked_add_i64(*sa_cents, taken_si, "setAsideCents")?;
                    *tot_sa_int = checked_add_i64(*tot_sa_int, taken_si, "totalSetAsideFromInt")?;
                }
            }
            Ok(())
        };

        // Unified chronological lifecycle dates for AMORTIZED (matches DSI & MOB, #114).
        let amort_has_neg_or_forgive =
            parsed_int_adjs.iter().any(|(_, _, a)| a.amount_cents < 0) || !forgive_events.is_empty();
        let amort_lifecycle_dates = collect_lifecycle_dates(
            snapshot,
            forgive_events.iter().map(|&(d, ..)| d),
            &parsed_int_adjs,
            !forgive_events.is_empty(),
            true,
            &dated_fees,
            add_to_principal_events
                .iter()
                .map(|e| e.eff)
                .chain(set_aside_events.iter().map(|e| e.eff))
                .chain(re_age_events.iter().map(|&(d, ..)| d))
                .chain(live_recalc_batches.iter().filter(|b| b.ev_date <= snapshot).map(|b| b.ev_date))
                .chain(modify_events.iter().map(|e| e.eff))
                .chain(frequency_events.iter().map(|e| e.eff)),
        );
        let mut amort_lc_idx = 0usize;
        // #184: Something agreed between a payment and its refund counts with the money that was
        // kept, as if the rest had never come. So the refund counts just before the first change
        // since the payment; the bills it opens stay late from the refund day. Where interest runs
        // by the day (after last due, IO periods, rate changes), the refund keeps its own day,
        // except a `forgiveRemaining: true` closure always precedes the refund so a forgiven loan
        // is never resurrected.
        let refund_counts_on: Vec<Ymd> = forward_refunds
            .iter()
            .map(|rf| {
                let paid_info = rf
                    .linked_dep_id
                    .as_deref()
                    .and_then(|id| indexed_deposits.iter().find(|(_, _, d)| d.id == id))
                    .map(|&(d, _, dep)| (d, dep));
                let Some((paid_on, paid_dep)) = paid_info else {
                    return rf.eff;
                };
                let is_prin_extra = !paid_dep.apply_to.is_empty()
                    || paid_dep.excess_to == Some(DepositExcessPolicy::Principal)
                    || input.convert_excess_to_principal;
                let by_the_day = bill_dates.last().is_none_or(|&(_, d)| d < rf.eff)
                    || bill_dates
                        .iter()
                        .zip(&is_io_bill)
                        .any(|(&(_, d), &io)| io && d > paid_on)
                    || (is_prin_extra
                        && (parsed_changes.iter().any(|c| {
                            matches!(c.change, ServicingChange::Rate { .. })
                                && c.eff >= paid_on
                                && c.eff < rf.eff
                        }) || input
                            .rate_overrides
                            .iter()
                            .filter_map(|ro| Ymd::parse(&ro.effective_date))
                            .any(|d| d >= paid_on && d < rf.eff)));
                if by_the_day {
                    return forgive_events
                        .iter()
                        .filter(|f| f.5 && f.0 >= paid_on && f.0 < rf.eff)
                        .map(|f| f.0)
                        .min()
                        .unwrap_or(rf.eff);
                }
                amort_lifecycle_dates
                    .iter()
                    .copied()
                    .find(|&d| d >= paid_on && d < rf.eff)
                    .unwrap_or(rf.eff)
            })
            .collect();

        // #157: Credit-closure helper for AMORTIZED. Closes on `cd` whenever negative interest
        // adjustment / interest forgiveness covers all remaining principal + set-aside + interest
        // and no unpaid fees remain on `cd`.
        #[allow(clippy::too_many_arguments)]
        let try_close_amort_by_credit_on = |cd: Ymd,
                                            running_prin: &mut i64,
                                            total_paid_prin_r: i64,
                                            open_int_rem: &mut i64,
                                            fee_pushed_int: &mut i64,
                                            io_credit: &mut i64,
                                            forg_prin: i64,
                                            int_credit_to_prin: i64,
                                            sa_cents: &mut i64,
                                            tot_cap_prin: i64,
                                            tot_sa_prin: i64,
                                            int_credit: &mut i64,
                                            unused_cr: &mut i64,
                                            am_paid: &mut bool,
                                            po_date: &mut Option<Ymd>,
                                            settled_on: &mut Option<Ymd>,
                                            post_np: &mut Option<(Ymd, i64, i64)>,
                                            bills_ref: &mut [ServicingBill],
                                            bd_list: &[(Ymd, Ymd)],
                                            dc_list: &[i64],
                                            nb_list: &[i64],
                                            ae_list: &[i64],
                                            df_list: &[DatedFeeState],
                                            io_flags: &[bool],
                                            prin_tl: &mut Vec<(Ymd, i64)>,
                                            lines: &mut Vec<AccrualStretchLine>,
                                            warn_list: &mut Vec<ServicingWarning>|
         -> Result<bool, String> {
            if *am_paid || !amort_has_neg_or_forgive {
                return Ok(false);
            }
            if sum_unpaid_fees_at(cd, bills_ref, bd_list, df_list)? > 0 {
                return Ok(false);
            }
            if let Some((np_d, np_p, np_i)) = *post_np {
                let stub = if cd > np_d && np_p > 0 {
                    accrue_across_rates_and_anchors(
                        np_p, np_d, cd, effective_base_rate_m, &rate_overrides_m,
                        input.convention, input.rounding_mode, Some(effective_first_anchor),
                        &anchor_schedule.borrow(), ppy_u32, None, None,
                    )?
                    .0
                } else {
                    0
                };
                let net_int = checked_add_i64(np_i, stub, "amortCreditCloseNpInt")?;
                let prin_and_sa = checked_add_i64(np_p, *sa_cents, "amortCreditCloseNpPrinSa")?;
                if (prin_and_sa as i128) + (net_int as i128) > 0 {
                    return Ok(false);
                }
                if cd > np_d && np_p > 0 {
                    let _ = accrue_across_rates_and_anchors(
                        np_p, np_d, cd, effective_base_rate_m, &rate_overrides_m,
                        input.convention, input.rounding_mode, Some(effective_first_anchor),
                        &anchor_schedule.borrow(), ppy_u32, Some(lines),
                        Some("Amortized post-near-payoff credit-payoff accrual"),
                    )?;
                }
                let raw_cr = (-net_int).max(0);
                let applied_cr = raw_cr.min(prin_and_sa);
                emit_credit_exceeds_balance_warning(warn_list, None, cd, raw_cr, prin_and_sa, applied_cr);
                if applied_cr > 0 {
                    *unused_cr = checked_add_i64(*unused_cr, applied_cr, "unusedInterestCreditCents")?;
                }
                *running_prin = 0;
                *sa_cents = 0;
                *open_int_rem = 0;
                *fee_pushed_int = 0;
                *io_credit = 0;
                *int_credit = 0;
                *post_np = Some((cd, 0, 0));
                prin_tl.push((cd, 0));
                *am_paid = true;
                *po_date = Some(cd);
                *settled_on = Some(cd);
                drop_bill_fees_after_payoff(bills_ref, bd_list, cd, input.fees_count_toward_delinquency);
                for (b, &(_, due_y)) in bills_ref.iter_mut().zip(bd_list.iter()) {
                    if due_y <= cd {
                        b.remaining_due_cents = 0;
                        b.days_past_due = 0;
                        b.status = "PAID".into();
                    }
                }
                return Ok(true);
            }
            let q = compute_amortized_payoff_as_of(
                &waived_skip_intervals.borrow(),
                cd,
                schedule_start,
                opening_charged_through_cell.get(),
                opening_stub_opt,
                opening_split_opt,
            &opening_prepaid_periods.borrow(),
                initial_balance,
                *open_int_rem,
                *fee_pushed_int,
                *io_credit,
                &bal_mods_as_of_snapshot,
                total_paid_prin_r,
                forg_prin,
                int_credit_to_prin,
                *sa_cents,
                tot_cap_prin,
                tot_sa_prin,
                *int_credit,
                &principal_moves.borrow(),
                &amort_refund_moves.borrow(),
                bills_ref,
                bd_list,
                dc_list,
                nb_list,
                ae_list,
                opening_deferred_int_cell.get(),
                opening_next_bill_int,
                opening_at_end_int,
                df_list,
                effective_base_rate_m,
                &rate_overrides_m,
                input.convention,
                input.rounding_mode,
                effective_anchor_opt,
                &anchor_schedule.borrow(),
                ppy_u32,
                io_flags,
                prin_tl,
                None,
            )?;
            if q.payoff_total > 0 {
                return Ok(false);
            }
            let closed_by_credit = q.excess_int_credit > 0
                || q.unabsorbable_int_credit > 0
                || (q.real_rem_prin == 0 && *sa_cents == 0 && q.total_unpaid_interest == 0);
            if !closed_by_credit {
                return Ok(false);
            }
            let _ = compute_amortized_payoff_as_of(
                &waived_skip_intervals.borrow(),
                cd,
                schedule_start,
                opening_charged_through_cell.get(),
                opening_stub_opt,
                opening_split_opt,
            &opening_prepaid_periods.borrow(),
                initial_balance,
                *open_int_rem,
                *fee_pushed_int,
                *io_credit,
                &bal_mods_as_of_snapshot,
                total_paid_prin_r,
                forg_prin,
                int_credit_to_prin,
                *sa_cents,
                tot_cap_prin,
                tot_sa_prin,
                *int_credit,
                &principal_moves.borrow(),
                &amort_refund_moves.borrow(),
                bills_ref,
                bd_list,
                dc_list,
                nb_list,
                ae_list,
                opening_deferred_int_cell.get(),
                opening_next_bill_int,
                opening_at_end_int,
                df_list,
                effective_base_rate_m,
                &rate_overrides_m,
                input.convention,
                input.rounding_mode,
                effective_anchor_opt,
                &anchor_schedule.borrow(),
                ppy_u32,
                io_flags,
                prin_tl,
                Some(lines),
            )?;
            if q.unabsorbable_int_credit > 0 {
                warn_list.push(ServicingWarning {
                    code: "INTEREST_CREDIT_EXCEEDS_BALANCE".into(),
                    id: None,
                    date: Some(cd.to_iso()),
                    message: format!(
                        "Unapplied interest credit ({}¢) exceeds remaining principal and set-aside on payoff date {}; {}¢ could not be applied against principal (record a cash refund if due).",
                        q.excess_int_credit + q.unabsorbable_int_credit,
                        cd.to_iso(),
                        q.unabsorbable_int_credit
                    ),
                });
            }
            if q.excess_int_credit > 0 {
                *unused_cr = checked_add_i64(*unused_cr, q.excess_int_credit, "unusedInterestCreditCents")?;
            }
            *running_prin = 0;
            *sa_cents = 0;
            *open_int_rem = 0;
            *fee_pushed_int = 0;
            *io_credit = 0;
            *int_credit = 0;
            *post_np = Some((cd, 0, 0));
            prin_tl.push((cd, 0));
            *am_paid = true;
            *po_date = Some(cd);
            *settled_on = Some(cd);
            drop_bill_fees_after_payoff(bills_ref, bd_list, cd, input.fees_count_toward_delinquency);
            for (b, &(_, due_y)) in bills_ref.iter_mut().zip(bd_list.iter()) {
                if due_y <= cd {
                    b.remaining_due_cents = 0;
                    b.days_past_due = 0;
                    b.status = "PAID".into();
                }
            }
            Ok(true)
        };

        // Single-source-of-truth AMORTIZED lifecycle day step (shared by pre- and post-deposit loops).
        macro_rules! run_amort_lifecycle_day {
            ($d:expr, $include_snap_extras:expr) => {{
                let d: Ymd = $d;

                let mut earliest_lc_d: Option<Ymd> = None;
                while am_mod_idx < bal_mods_as_of_snapshot.len()
                    && bal_mods_as_of_snapshot[am_mod_idx].0 <= d
                {
                    let (md, amt) = bal_mods_as_of_snapshot[am_mod_idx];
                    am_mod_idx += 1;
                    running_loan_principal =
                        checked_add_i64(running_loan_principal, amt, "runningLoanPrincipalCents")?.max(0);
                    amort_prin_timeline.push((md, running_loan_principal));
                    earliest_lc_d = Some(earliest_lc_d.map_or(md, |e| e.min(md)));
                    apply_bal_mod_to_amort_np(md, amt, &mut amort_post_near_payoff, &mut accrual_lines)?;
                    if amt > 0 && running_loan_principal > 0 {
                        let was_po = amort_paid_off || amort_settled_on.is_some() && running_loan_principal == amt;
                        let po_prev = amort_settled_on.or(paid_off_date);
                        amort_paid_off = false;
                        paid_off_date = None;
                        if was_po {
                            if let Some(sd) = po_prev {
                                settled_on_any = settled_on_any.or(Some(sd));
                                reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                                rebuild_reopened_bills_after_payoff(
                                    sd, md, amt, 0, true, false, active_regular_pmt,
                                    input.billing_model, input.convention, input.rounding_mode,
                                    use_anchor_for_conv, effective_first_anchor,
                                    effective_base_rate_m, &rate_overrides_m, &anchor_schedule.borrow(),
                                    &period_anchor_days, &period_freqs_cell.borrow(), &period_sm_pairs_cell.borrow(), active_freq_cell.get(),
                                    active_sm_pair, false, &mut bills, &bill_dates,
                                    &mut deposit_traces, &mut bill_reopen_due_floor, &rate_timeline,
                                )?;
                            }
                        }
                    }
                }
                let prev_p_lc = running_loan_principal;
                apply_amort_forgive_up_to(
                    d,
                    false,
                    &mut am_forgive_idx,
                    &mut am_int_adj_idx,
                    &mut running_loan_principal,
                    total_paid_prin_running,
                    &mut amort_opening_int_remaining,
                    &mut amort_fee_pushed_int,
                    &mut amort_io_overpaid_credit,
                    &mut amort_forgiven_prin,
                    &mut amort_forgiven_int,
                    &mut amort_int_credit_to_prin,
                    &mut set_aside_cents,
                    &mut total_capitalized_principal_cents,
                    &mut total_set_aside_from_principal_cents,
                    &mut amort_unapplied_int_credit,
                    &mut total_forgiven_cents,
                    &mut amort_paid_off,
                    &mut paid_off_date,
                    &mut amort_post_near_payoff,
                    &mut bills,
                    &bill_dates,
                    &deferred_carried_after,
                    &next_bill_carried_after,
                    &at_end_carried_after,
                    &is_io_bill,
                    &amort_prin_timeline,
                    &mut dated_fees,
                )?;
                if amort_paid_off && amort_settled_on.is_none() {
                    amort_settled_on = paid_off_date;
                }
                apply_amort_int_adjs_up_to(
                    d,
                    &mut am_int_adj_idx,
                    &mut amort_opening_int_remaining,
                    &mut amort_unapplied_int_credit,
                    &mut running_loan_principal,
                    &mut amort_int_credit_to_prin,
                    &mut amort_post_near_payoff,
                    total_paid_prin_running,
                    amort_fee_pushed_int,
                    amort_io_overpaid_credit,
                    amort_forgiven_prin,
                    set_aside_cents,
                    total_capitalized_principal_cents,
                    total_set_aside_from_principal_cents,
                    &bills,
                    &bill_dates,
                    &deferred_carried_after,
                    &next_bill_carried_after,
                    &at_end_carried_after,
                    &dated_fees,
                    &is_io_bill,
                    &amort_prin_timeline,
                )?;
                let _ = try_close_amort_by_credit_on(
                    d, &mut running_loan_principal, total_paid_prin_running,
                    &mut amort_opening_int_remaining, &mut amort_fee_pushed_int,
                    &mut amort_io_overpaid_credit, amort_forgiven_prin, amort_int_credit_to_prin,
                    &mut set_aside_cents, total_capitalized_principal_cents,
                    total_set_aside_from_principal_cents, &mut amort_unapplied_int_credit,
                    &mut unused_interest_credit_cents, &mut amort_paid_off, &mut paid_off_date,
                    &mut amort_settled_on, &mut amort_post_near_payoff, &mut bills, &bill_dates,
                    &deferred_carried_after, &next_bill_carried_after, &at_end_carried_after,
                    &dated_fees, &is_io_bill, &mut amort_prin_timeline, &mut accrual_lines, &mut warnings,
                )?;
                apply_amort_cap_and_set_aside_up_to(
                    d,
                    false,
                    &mut am_cap_idx,
                    &mut am_sa_idx,
                    &mut running_loan_principal,
                    &mut amort_opening_int_remaining,
                    &mut amort_fee_pushed_int,
                    &mut set_aside_cents,
                    &mut total_capitalized_principal_cents,
                    &mut total_set_aside_from_principal_cents,
                    &mut total_set_aside_from_interest_cents,
                    &mut bills,
                    &bill_dates,
                    &mut dated_fees,
                )?;
                if running_loan_principal != prev_p_lc {
                    amort_prin_timeline.push((d, running_loan_principal));
                    earliest_lc_d = Some(earliest_lc_d.map_or(d, |e| e.min(d)));
                }
                if let Some(cd) = earliest_lc_d {
                    let reclass_lc = refresh_io_bills(
                        &amort_prin_timeline,
                        Some(cd),
                        true,
                        &mut bills,
                        &bill_dates,
                        &mut deferred_carried_after,
                        &mut next_bill_carried_after,
                        &mut at_end_carried_after,
                        &is_io_bill,
                        &period_anchor_days,
                    )?;
                    apply_io_reclass(
                        reclass_lc,
                        &mut amort_fee_pushed_int,
                        &mut amort_io_overpaid_credit,
                    )?;
                }
                apply_re_age_up_to(
                    d,
                    &mut re_age_idx,
                    &mut bills,
                    &mut bill_dates,
                    &mut deferred_carried_after,
                    &mut next_bill_carried_after,
                    &mut at_end_carried_after,
                    &mut period_anchor_days,
                    &mut is_io_bill,
                    &mut warnings,
                    post_last_bill_anchor,
                    active_sm_pair,
                )?;
                let paid_before_lr = if input.billing_model == BillingModel::Amortized
                    && live_recalc_idx < live_recalc_batches.len()
                    && bills.iter().zip(bill_dates.iter()).any(|(b, &(_, bd))| bd > d && b.total_paid_cents > 0)
                    && (set_aside_events.iter().any(|e| e.eff <= d)
                        || add_to_principal_events.iter().any(|e| e.eff <= d)
                        || forgive_events.iter().any(|e| e.0 <= d && e.2 > 0)
                        || amort_int_credit_spilled_dates.borrow().iter().any(|&sd| sd <= d)
                        || !amort_paid_ahead.borrow().is_empty())
                {
                    Some(
                        bills
                            .iter()
                            .map(|b| (b.scheduled_interest_cents, b.scheduled_principal_cents, b.paid_interest_cents, b.paid_principal_cents, b.paid_fees_cents))
                            .collect::<Vec<_>>(),
                    )
                } else {
                    None
                };
                if !amort_paid_off && amort_post_near_payoff.is_none() {
                    let dated_fees_at_d: i64 = if $include_snap_extras && d == snapshot
                        && default_waterfall.first().is_some_and(|b| b == "FEES")
                        && !input.fees_count_toward_delinquency
                    {
                        dated_fees
                            .iter()
                            .filter(|df| {
                                df.effective_date <= d && df.waived_date.is_none_or(|w| d < w)
                            })
                            .map(|df| (df.amount_cents - df.paid_cents).max(0))
                            .sum()
                    } else {
                        0
                    };
                    apply_live_recalc_up_to(
                        d,
                        false,
                        &mut live_recalc_idx,
                        &mut live_recalc_occurred,
                        &mut active_regular_pmt,
                        LiveRecalcContext {
                            real_principal: running_loan_principal,
                            interest_to: None,
                            bal_mods_applied: am_mod_idx,
                            cur_set_aside: set_aside_cents,
                            future_unpaid_dated_fees: dated_fees_at_d,
                            future_opening_int: if $include_snap_extras && d == snapshot {
                                amort_opening_int_remaining.max(0)
                            } else {
                                0
                            },
                            future_int_credit: if $include_snap_extras && d == snapshot {
                                amort_unapplied_int_credit.max(0)
                            } else {
                                0
                            },
                            dsi_carry: None,
                        },
                        &mut bills,
                        &bill_dates,
                        &mut deferred_carried_after,
                        &mut next_bill_carried_after,
                        &mut at_end_carried_after,
                        &period_anchor_days,
                        &is_io_bill,
                    )?;
                    if let Some(before) = paid_before_lr {
                        let principal_before_interest = input.allocation_strategy == AllocationStrategy::CustomOrder
                            && default_waterfall.iter().position(|b| b == "PRINCIPAL")
                                < default_waterfall.iter().position(|b| b == "INTEREST");
                        let (net_dp, unnamed_dp) = reconcile_amort_paid_ahead_after_prin_move(
                            d,
                            &before,
                            input.fees_count_toward_delinquency,
                            principal_before_interest,
                            &mut bills,
                            &bill_dates,
                            &mut deposit_traces,
                            &mut total_overpayment_cents,
                        )?;
                        amort_opening_prin_reclass = checked_add_i64(
                            amort_opening_prin_reclass,
                            unnamed_dp,
                            "amortOpeningPrinReclass",
                        )?;
                        if net_dp != 0 {
                            running_loan_principal = (running_loan_principal - net_dp).max(0);
                            total_paid_prin_running = (total_paid_prin_running + net_dp).max(0);
                            amort_prin_timeline.push((d, running_loan_principal));
                        }
                    }
                }
                if amort_fee_pushed_int > 0
                    && (modify_events.get(modify_idx).is_some_and(|e| e.eff <= d)
                        || frequency_events.get(frequency_idx).is_some_and(|e| e.eff <= d))
                {
                    amort_opening_int_remaining = checked_add_i64(
                        amort_opening_int_remaining,
                        amort_fee_pushed_int,
                        "modifyFeePushedInt",
                    )?;
                    amort_fee_pushed_int = 0;
                }
                if modify_idx < modify_events.len()
                    && modify_events[modify_idx].eff <= d
                    && !modify_settled_cell.borrow()[modify_idx]
                {
                    let q_pre = compute_amortized_payoff_as_of(
                        &waived_skip_intervals.borrow(),
                        d,
                        schedule_start,
                        opening_charged_through_cell.get(),
                        opening_stub_opt,
                        opening_split_opt,
            &opening_prepaid_periods.borrow(),
                        initial_balance,
                        amort_opening_int_remaining,
                        amort_fee_pushed_int,
                        amort_io_overpaid_credit,
                        &bal_mods_as_of_snapshot,
                        total_paid_prin_running,
                        amort_forgiven_prin,
                        amort_int_credit_to_prin,
                        set_aside_cents,
                        total_capitalized_principal_cents,
                        total_set_aside_from_principal_cents,
                        amort_unapplied_int_credit,
                        &principal_moves.borrow(),
                        &amort_refund_moves.borrow(),
                        &bills,
                        &bill_dates,
                        &deferred_carried_after,
                        &next_bill_carried_after,
                        &at_end_carried_after,
                        opening_deferred_int_cell.get(),
                        opening_next_bill_int,
                        opening_at_end_int,
                        &dated_fees,
                        effective_base_rate_m,
                        &rate_overrides_m,
                        input.convention,
                        input.rounding_mode,
                        effective_anchor_opt,
                        &anchor_schedule.borrow(),
                        ppy_u32,
                        &is_io_bill,
                        &amort_prin_timeline,
                        Some(&mut accrual_lines),
                    )?;
                    if q_pre.stub_earned > 0 {
                        amort_opening_int_remaining = checked_add_i64(
                            amort_opening_int_remaining,
                            q_pre.stub_earned,
                            "amortPreModifyStub",
                        )?;
                    }
                }
                if let Some(agreed) = modify_events.get(modify_idx).map(|e| e.eff).filter(|&e| e <= d) {
                    let (to_interest, to_principal, unnamed_to_prin) = release_payments_on_replaced_bills(
                        agreed,
                        running_loan_principal,
                        Some(amort_opening_int_remaining),
                        Some(&mut opening_prepaid_periods.borrow_mut()),
                        &bills,
                        &bill_dates,
                        &mut deposit_traces,
                        &mut bill_gap_credits.borrow_mut(),
                    )?;
                    if opening_charged_through_cell.get().is_some_and(|ct| ct > agreed) {
                        opening_charged_through_cell.set(Some(agreed));
                    }
                    amort_opening_prin_reclass = checked_add_i64(
                        amort_opening_prin_reclass,
                        unnamed_to_prin,
                        "amortOpeningPrinReclass",
                    )?;
                    amort_opening_int_remaining -= to_interest;
                    running_loan_principal -= to_principal;
                    total_paid_prin_running =
                        checked_add_i64(total_paid_prin_running, to_principal, "totalPaidPrincipalCents")?;
                    if to_principal > 0 {
                        amort_prin_timeline.push((agreed, running_loan_principal));
                    }
                }
                apply_modify_up_to(
                    d,
                    false,
                    &mut modify_idx,
                    &mut running_loan_principal,
                    &mut amort_opening_int_remaining,
                    None,
                    Some(&mut opening_deferred_int),
                    &mut set_aside_cents,
                    &mut total_forgiven_cents,
                    &mut total_capitalized_principal_cents,
                    &mut total_set_aside_from_principal_cents,
                    &mut total_set_aside_from_interest_cents,
                    &mut active_regular_pmt,
                    &mut bills,
                    &mut bill_dates,
                    &mut deferred_carried_after,
                    &mut next_bill_carried_after,
                    &mut at_end_carried_after,
                    &mut period_anchor_days,
                    &mut is_io_bill,
                    &mut modifications_records,
                    &mut post_last_bill_anchor,
                    &mut active_sm_pair,
                )?;
                opening_deferred_int_cell.set(opening_deferred_int);
                sm_pair_cell.set(active_sm_pair);
                if let Some(agreed) = frequency_events.get(frequency_idx).map(|e| e.eff).filter(|&e| e <= d) {
                    let any_replaced_paid = bills
                        .iter()
                        .zip(bill_dates.iter())
                        .any(|(b, &(_, dd))| dd > agreed && b.total_paid_cents > 0)
                        || opening_prepaid_periods.borrow().iter().any(|&(_, dd, _, pi)| dd > agreed && pi > 0);
                    let earliest_drained_ps = opening_prepaid_periods
                        .borrow()
                        .iter()
                        .filter(|&&(_, dd, _, _)| dd > agreed)
                        .map(|&(ps, _, _, _)| ps)
                        .min();
                    let q_pre_stub = if any_replaced_paid {
                        compute_amortized_payoff_as_of(
                            &waived_skip_intervals.borrow(),
                            agreed,
                            schedule_start,
                            opening_charged_through_cell.get(),
                            opening_stub_opt,
                            opening_split_opt,
                            &opening_prepaid_periods.borrow(),
                            initial_balance,
                            amort_opening_int_remaining,
                            amort_fee_pushed_int,
                            amort_io_overpaid_credit,
                            &bal_mods_as_of_snapshot,
                            total_paid_prin_running,
                            amort_forgiven_prin,
                            amort_int_credit_to_prin,
                            set_aside_cents,
                            total_capitalized_principal_cents,
                            total_set_aside_from_principal_cents,
                            amort_unapplied_int_credit,
                            &principal_moves.borrow(),
                            &amort_refund_moves.borrow(),
                            &bills,
                            &bill_dates,
                            &deferred_carried_after,
                            &next_bill_carried_after,
                            &at_end_carried_after,
                            opening_deferred_int_cell.get(),
                            opening_next_bill_int,
                            opening_at_end_int,
                            &dated_fees,
                            effective_base_rate_m,
                            &rate_overrides_m,
                            input.convention,
                            input.rounding_mode,
                            effective_anchor_opt,
                            &anchor_schedule.borrow(),
                            ppy_u32,
                            &is_io_bill,
                            &amort_prin_timeline,
                            None,
                        )?
                        .stub_earned
                    } else {
                        0
                    };
                    let (to_interest, to_principal, unnamed_to_prin) = release_payments_on_replaced_bills(
                        agreed,
                        running_loan_principal,
                        Some(amort_opening_int_remaining),
                        Some(&mut opening_prepaid_periods.borrow_mut()),
                        &bills,
                        &bill_dates,
                        &mut deposit_traces,
                        &mut bill_gap_credits.borrow_mut(),
                    )?;
                    if opening_charged_through_cell.get().is_some_and(|ct| ct > agreed) {
                        opening_charged_through_cell.set(Some(earliest_drained_ps.unwrap_or(agreed)));
                    }
                    amort_opening_prin_reclass = checked_add_i64(
                        amort_opening_prin_reclass,
                        unnamed_to_prin,
                        "amortOpeningPrinReclass",
                    )?;
                    amort_opening_int_remaining -= to_interest;
                    running_loan_principal -= to_principal;
                    total_paid_prin_running =
                        checked_add_i64(total_paid_prin_running, to_principal, "totalPaidPrincipalCents")?;
                    if to_principal > 0 {
                        amort_prin_timeline.push((agreed, running_loan_principal));
                    }
                    if any_replaced_paid && q_pre_stub > 0 {
                        let first_ps = bill_dates
                            .iter()
                            .take_while(|&&(_, dd)| dd <= agreed)
                            .last()
                            .map(|&(_, dd)| dd)
                            .or_else(|| opening_charged_through_cell.get())
                            .or_else(|| opening_parsed.as_ref().and_then(|po| po.current_period_start))
                            .unwrap_or(schedule_start);
                        if agreed > first_ps {
                            let open_prin_before: i64 = bills
                                .iter()
                                .zip(bill_dates.iter())
                                .filter(|(b, &(_, dd))| dd <= agreed && b.remaining_due_cents > 0)
                                .map(|(b, _)| (b.scheduled_principal_cents - b.paid_principal_cents).max(0))
                                .fold(0i64, i64::saturating_add);
                            let new_freq_prin = (running_loan_principal - open_prin_before).max(0);
                            let earlier_rates: Vec<(Ymd, i64)> = rate_overrides_m
                                .iter()
                                .copied()
                                .filter(|&(rd, _)| rd <= agreed)
                                .collect();
                            let first_open = bill_dates.iter().position(|&(_, dd)| dd > agreed);
                            let stub_after = cut_month(
                                new_freq_prin,
                                first_ps,
                                agreed,
                                first_open.map(|at| &bills[at]),
                                first_open.is_some_and(|at| is_io_bill[at]),
                            )?
                            .interest(agreed, |balance, from, to| {
                                accrue_across_rates_and_anchors(
                                    balance,
                                    from,
                                    to,
                                    effective_base_rate_m,
                                    &earlier_rates,
                                    input.convention,
                                    input.rounding_mode,
                                    effective_anchor_opt,
                                    &anchor_schedule.borrow(),
                                    ppy_u32,
                                    None,
                                    None,
                                )
                                .map(|(interest, _)| interest)
                            })?;
                            let pre_delta = q_pre_stub.saturating_sub(stub_after).max(0);
                            if pre_delta > 0 {
                                amort_opening_int_remaining = checked_add_i64(
                                    amort_opening_int_remaining,
                                    pre_delta,
                                    "amortPreFreqPrepaidDelta",
                                )?;
                            }
                        }
                    }
                }
                if apply_frequency_up_to(
                    d,
                    false,
                    &mut frequency_idx,
                    running_loan_principal,
                    &mut amort_opening_int_remaining,
                    Some(&mut opening_deferred_int),
                    set_aside_cents,
                    None,
                    &mut active_regular_pmt,
                    &mut bills,
                    &mut bill_dates,
                    &mut deferred_carried_after,
                    &mut next_bill_carried_after,
                    &mut at_end_carried_after,
                    &mut period_anchor_days,
                    &mut is_io_bill,
                    &mut post_last_bill_anchor,
                    &mut active_sm_pair,
                )? {
                    opening_deferred_int_cell.set(opening_deferred_int);
                    sm_pair_cell.set(active_sm_pair);
                }
            }};
        }

        let mut dep_queue = init_dep_queue();
        loop {
            let pick_idx = dep_queue
                .len()
                .checked_sub(1)
                .filter(|&i| !on_due_date_mode || dep_queue[i].exec_date <= snapshot);
            let wake_only = pick_idx.is_none();
            let peek_post_snap = pick_idx.is_some_and(|pi| {
                post_snapshot_dep_start.is_some_and(|s| dep_queue[pi].seq >= s)
            });
            let (eff_val, peek_is_adhoc, peek_id) = if let Some(pi) = pick_idx {
                (
                    dep_queue[pi].exec_date,
                    dep_queue[pi].dep.is_adhoc_refund,
                    dep_queue[pi].dep.id.as_str(),
                )
            } else if on_due_date_mode
                && dep_queue.iter().any(|q| q.was_held)
                && forward_refunds
                    .iter()
                    .enumerate()
                    .any(|(i, rf)| !processed_fwd_refund[i] && rf.eff <= snapshot)
            {
                (snapshot, false, "")
            } else {
                break;
            };
            let eff = &eff_val;
            let mut queue_changed = false;
            // #147, #163, #183, #184: Interleave AMORTIZED lifecycle events and forward-dated cash refunds
            // strictly chronologically so a rebuild (e.g. `RATE RECALCULATE`) absorbs
            // `amort_paid_ahead` before a later refund runs.
            loop {
                // #184: Close to payoff, interest runs by the day; while a deposit is unapplied under
                // `ON_DUE_DATE` (#183), keep the refund's own day so waiting deposits settle cleanly.
                let own_day = amort_paid_off || amort_post_near_payoff.is_some();
                let counts_on = |i: usize| {
                    if own_day
                        || refund_counts_on[i] == forward_refunds[i].eff
                        || (input.early_installments == EarlyInstallmentRule::OnDueDate
                            && forward_refunds[i].linked_dep_id.as_deref().is_some_and(|lid| {
                                !deposit_traces
                                    .iter()
                                    .any(|t| t.deposit_id == lid && t.applied_as_of_snapshot)
                            }))
                    {
                        forward_refunds[i].eff
                    } else {
                        refund_counts_on[i]
                    }
                };
                let next_rf = (0..forward_refunds.len())
                    .filter(|&i| {
                        if processed_fwd_refund[i] {
                            return false;
                        }
                        let rf = &forward_refunds[i];
                        if wake_only {
                            rf.eff <= snapshot
                        } else if peek_is_adhoc {
                            counts_on(i) < *eff || rf.adhoc_dep.is_some_and(|ad| ad.id == peek_id)
                        } else {
                            counts_on(i) < *eff
                                || (counts_on(i) == *eff
                                    && rf.linked_dep_id.as_deref().is_some_and(|lid| {
                                        deposit_traces
                                            .iter()
                                            .any(|t| t.deposit_id == lid && t.applied_as_of_snapshot)
                                    }))
                        }
                    })
                    .min_by_key(|&i| (counts_on(i), i));
                let next_lc = amort_lifecycle_dates.get(amort_lc_idx).copied().filter(|&d| {
                    d <= snapshot
                        && if !wake_only && !peek_is_adhoc && *eff <= snapshot {
                            if peek_post_snap {
                                d <= *eff
                            } else {
                                d < *eff
                            }
                        } else {
                            next_rf.is_some_and(|ri| d < counts_on(ri))
                        }
                });
                if let Some(d) = next_lc.filter(|&d| next_rf.is_none_or(|ri| d < counts_on(ri))) {
                    amort_lc_idx += 1;
                    run_amort_lifecycle_day!(d, false);
                } else if let Some(ri) = next_rf {
                    processed_fwd_refund[ri] = true;

                    let rf_ev = &forward_refunds[ri];
                    let ref_d = counts_on(ri);
                    if try_refund_held_deposit(
                        rf_ev,
                        &mut dep_queue,
                        &mut deposit_traces,
                        &mut total_refunded_cents,
                        running_loan_principal,
                    )? {
                        queue_changed = true;
                        break;
                    }
                    let was_paid_off = amort_paid_off
                        || (running_loan_principal == 0 && set_aside_cents == 0 && amort_post_near_payoff.is_some_and(|(_, p, i)| p == 0 && i <= 0));
                    let nsc_rf = non_slice_credits_for(&bills);
                    sync_bill_payment_slices_to_totals(&mut bills, &mut deposit_traces, &nsc_rf);
                    let rf_out = apply_cash_refund_event(
                        input,
                        rf_ev.eff,
                        &rf_ev.refund,
                        rf_ev.linked_dep_id.as_deref(),
                        rf_ev.adhoc_dep,
                        was_paid_off,
                        running_loan_principal,
                        &mut total_refunded_cents,
                        &mut total_overpayment_cents,
                        &mut deposit_traces,
                        &mut bills,
                        &bill_dates,
                        &mut bill_reopen_due_floor,
                        &mut dated_fees,
                        &mut bill_gap_credits.borrow_mut(),
                    )?;
                    let (rev_prin, rev_int) = (rf_out.rev_prin, rf_out.rev_int);
                    let unbilled_rev_int = (rev_int - rf_out.rev_cash_bill_int - rf_out.rev_io_reclass_int).max(0);
                    if rf_out.rev_io_reclass_int > 0 {
                        let off_io = rf_out.rev_io_reclass_int.min(amort_io_overpaid_credit);
                        amort_io_overpaid_credit -= off_io;
                        let rem_io_rev = rf_out.rev_io_reclass_int - off_io;
                        if rem_io_rev > 0 {
                            amort_opening_int_remaining = checked_add_i64(
                                amort_opening_int_remaining,
                                rem_io_rev,
                                "amortRefundIoReclassInt",
                            )?;
                        }
                    }
                    if rf_out.rev_gap_pushed_int > 0 {
                        amort_fee_pushed_int = (amort_fee_pushed_int - rf_out.rev_gap_pushed_int).max(0);
                    }
                    if rev_prin > 0 || rev_int > 0 {
                        let po_prev = amort_settled_on.or(paid_off_date);
                        if was_paid_off && settled_on_any.is_none() {
                            settled_on_any = po_prev.or(Some(ref_d));
                        }
                        if was_paid_off {
                            reopened_on_any = Some(reopened_on_any.map_or(ref_d, |e| e.max(ref_d)));
                            amort_paid_off = false;
                            paid_off_date = None;
                        }
                        running_loan_principal = checked_add_i64(running_loan_principal, rev_prin, "amortRefundPrin")?;
                        total_paid_prin_running = (total_paid_prin_running - rev_prin).max(0);
                        if rev_prin > 0 {
                            amort_prin_timeline.push((ref_d, running_loan_principal));
                            if was_paid_off {
                                principal_moves.borrow_mut().push((ref_d, rev_prin));
                            } else {
                                let absorbed = move_refunded_principal(
                                    ref_d,
                                    rf_out.rev_prin_on_top,
                                    &mut amort_paid_ahead.borrow_mut(),
                                    &mut amort_refund_moves.borrow_mut(),
                                );
                                if absorbed > 0
                                    && live_recalc_occurred
                                    && !amort_paid_off
                                    && amort_post_near_payoff.is_none()
                                    && bill_dates.iter().any(|&(_, d)| d > ref_d)
                                {
                                    apply_one_recalc_batch(
                                        LiveRecalcBatch {
                                            ev_date: ref_d,
                                            recalc_payment: false,
                                            first_due_override: None,
                                            scra_reduction: None,
                                        },
                                        live_recalc_idx,
                                        true,
                                        &mut live_recalc_occurred,
                                        &mut active_regular_pmt,
                                        LiveRecalcContext {
                                            real_principal: running_loan_principal,
                                            interest_to: None,
                                            bal_mods_applied: am_mod_idx,
                                            cur_set_aside: set_aside_cents,
                                            future_unpaid_dated_fees: 0,
                                            future_opening_int: 0,
                                            future_int_credit: 0,
                                            dsi_carry: None,
                                        },
                                        &mut bills,
                                        &bill_dates,
                                        &mut deferred_carried_after,
                                        &mut next_bill_carried_after,
                                        &mut at_end_carried_after,
                                        &period_anchor_days,
                                        &is_io_bill,
                                    )?;
                                }
                                let reclass_rf = refresh_io_bills(
                                    &amort_prin_timeline,
                                    Some(ref_d),
                                    true,
                                    &mut bills,
                                    &bill_dates,
                                    &mut deferred_carried_after,
                                    &mut next_bill_carried_after,
                                    &mut at_end_carried_after,
                                    &is_io_bill,
                                    &period_anchor_days,
                                )?;
                                apply_io_reclass(
                                    reclass_rf,
                                    &mut amort_fee_pushed_int,
                                    &mut amort_io_overpaid_credit,
                                )?;
                            }
                        }
                        if let Some((np_d, np_p, np_i)) = amort_post_near_payoff {
                            let acc = if ref_d > np_d && np_p > 0 {
                                accrue_across_rates_and_anchors(
                                    np_p, np_d, ref_d, effective_base_rate_m, &rate_overrides_m,
                                    input.convention, input.rounding_mode, effective_anchor_opt,
                                    &anchor_schedule.borrow(), ppy_u32, None, None,
                                )?.0
                            } else {
                                0
                            };
                            amort_post_near_payoff = Some((
                                ref_d.max(np_d),
                                checked_add_i64(np_p, rev_prin, "amortRefundNpPrin")?,
                                checked_add_i64(checked_add_i64(np_i, acc, "amortRefundNpInt")?, rev_int, "amortRefundNpInt")?,
                            ));
                        } else if unbilled_rev_int > 0 {
                            amort_opening_int_remaining = checked_add_i64(amort_opening_int_remaining, unbilled_rev_int, "amortRefundOpenInt")?;
                        }
                        if was_paid_off {
                            rebuild_reopened_bills_after_payoff(
                                po_prev.unwrap_or(ref_d), ref_d, rev_prin, rev_int, false,
                                paid_ahead_for_refund(rf_ev.linked_dep_id.as_deref()), active_regular_pmt,
                                input.billing_model, input.convention, input.rounding_mode,
                                use_anchor_for_conv, effective_first_anchor,
                                effective_base_rate_m, &rate_overrides_m, &anchor_schedule.borrow(),
                                &period_anchor_days, &period_freqs_cell.borrow(), &period_sm_pairs_cell.borrow(), active_freq_cell.get(),
                                active_sm_pair, false, &mut bills, &bill_dates,
                                &mut deposit_traces, &mut bill_reopen_due_floor, &rate_timeline,
                            )?;
                        }
                    }
                    if on_due_date_mode && wake_held_deposit(&mut dep_queue, &bills, &bill_dates, rf_ev.eff) {
                        queue_changed = true;
                        break;
                    }
                } else {
                    break;
                }
            }
            if queue_changed || wake_only {
                continue;
            }
            let mut q = dep_queue.remove(pick_idx.unwrap());
            let eff_owned = q.exec_date;
            let eff = &eff_owned;
            let dep = q.dep;
            if dep.is_adhoc_refund {
                continue;
            }
            if !q.initial_refund_counted {
                q.returned_as_of = deposit_returned_as_of(dep, snapshot, as_known_on)?;
                for r in &dep.refunds {
                    if !event_known_on(&r.entered_date, as_known_on)? {
                        continue;
                    }
                    if Ymd::parse(&r.effective_date).is_some_and(|d| {
                        d <= snapshot && (r.mode == RefundMode::BackdatedReversal || d <= q.orig_eff)
                    }) {
                        q.refunded_as_of =
                            checked_add_i64(q.refunded_as_of, r.amount_cents.max(0), "refundedCents")?;
                        q.active_refunds_as_of.push(r.clone());
                    }
                }
                q.initial_refund_counted = true;
                let applied_now_init =
                    dep.active && !q.returned_as_of && !dep.is_adhoc_refund && q.orig_eff <= snapshot;
                if applied_now_init {
                    total_refunded_cents =
                        checked_add_i64(total_refunded_cents, q.refunded_as_of, "totalRefundedCents")?;
                }
            }
            let returned_as_of = q.returned_as_of;
            let refunded_as_of = q.refunded_as_of;
            let active_refunds_as_of = q.active_refunds_as_of.clone();
            let net_cash = (dep.amount_cents - refunded_as_of).max(0);
            let applied_now = dep.active && !returned_as_of && !dep.is_adhoc_refund && *eff <= snapshot;

            // Advance chronological balance modifications up to `eff` (#31)
            if applied_now {
                let mut earliest_bm_date: Option<Ymd> = None;
                while am_mod_idx < bal_mods_as_of_snapshot.len() && bal_mods_as_of_snapshot[am_mod_idx].0 <= *eff {
                    let (md, amt) = bal_mods_as_of_snapshot[am_mod_idx];
                    am_mod_idx += 1;
                    running_loan_principal = checked_add_i64(running_loan_principal, amt, "runningLoanPrincipalCents")?.max(0);
                    amort_prin_timeline.push((md, running_loan_principal));
                    earliest_bm_date = Some(earliest_bm_date.map_or(md, |e| e.min(md)));
                    apply_bal_mod_to_amort_np(md, amt, &mut amort_post_near_payoff, &mut accrual_lines)?;
                    if amt > 0 && running_loan_principal > 0 {
                        let was_po = amort_paid_off || amort_settled_on.is_some() && running_loan_principal == amt;
                        let po_prev = amort_settled_on.or(paid_off_date);
                        amort_paid_off = false;
                        paid_off_date = None;
                        if was_po {
                            if let Some(sd) = po_prev {
                                settled_on_any = settled_on_any.or(Some(sd));
                                reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                                rebuild_reopened_bills_after_payoff(
                                    sd, md, amt, 0, true, false, active_regular_pmt,
                                    input.billing_model, input.convention, input.rounding_mode,
                                    use_anchor_for_conv, effective_first_anchor,
                                    effective_base_rate_m, &rate_overrides_m, &anchor_schedule.borrow(),
                                    &period_anchor_days, &period_freqs_cell.borrow(), &period_sm_pairs_cell.borrow(), active_freq_cell.get(),
                                    active_sm_pair, false, &mut bills, &bill_dates,
                                    &mut deposit_traces, &mut bill_reopen_due_floor, &rate_timeline,
                                )?;
                            }
                        }
                    }
                }
                if let Some(bm_d) = earliest_bm_date {
                    let reclass_bm = refresh_io_bills(
                        &amort_prin_timeline,
                        Some(bm_d),
                        true,
                        &mut bills,
                        &bill_dates,
                        &mut deferred_carried_after,
                        &mut next_bill_carried_after,
                        &mut at_end_carried_after,
                        &is_io_bill,
                        &period_anchor_days,
                    )?;
                    apply_io_reclass(
                        reclass_bm,
                        &mut amort_fee_pushed_int,
                        &mut amort_io_overpaid_credit,
                    )?;
                }
            }

            if !applied_now || net_cash == 0 {
                deposit_traces.push(DepositAllocationTrace {
                    deposit_id: dep.id.clone(),
                    effective_date: eff.to_iso(),
                    channel: dep.channel.clone(),
                    note: dep.note.clone(),
                    gross_amount_cents: dep.amount_cents,
                    refunded_cents: refunded_as_of,
                    net_applied_cents: 0,
                    excess_to_principal_cents: 0,
                    unallocated_excess_cents: 0,
                    allocated_fees_cents: 0,
                    allocated_interest_cents: 0,
                    allocated_principal_cents: 0,
                    loan_principal_before_cents: running_loan_principal,
                    loan_principal_after_cents: running_loan_principal,
                    bills_touched: Vec::new(),
                    bill_allocations: Vec::new(),
                    refunds: active_refunds_as_of,
                    active: dep.active && !returned_as_of,
                    applied_as_of_snapshot: applied_now,
                    held_until_due_date: None,
                });
                continue;
            }
            if let Some(hook) = late_fee_hook.as_deref_mut() {
                flush_late_fee_cutoffs(
                    Some(*eff),
                    hook,
                    &bills,
                    &bill_dates,
                    running_loan_principal,
                    &mut dated_fees,
                    true,
                )?;
            }

            // Same-day partial FORGIVE (forgiveRemaining: false), ADD_TO_PRINCIPAL, SET_ASIDE and RE_AGE come before today's payment (#134).
            let prin_before_changes = running_loan_principal;
            apply_amort_forgive_up_to(
                *eff,
                true,
                &mut am_forgive_idx,
                &mut am_int_adj_idx,
                &mut running_loan_principal,
                total_paid_prin_running,
                &mut amort_opening_int_remaining,
                &mut amort_fee_pushed_int,
                &mut amort_io_overpaid_credit,
                &mut amort_forgiven_prin,
                &mut amort_forgiven_int,
                &mut amort_int_credit_to_prin,
                &mut set_aside_cents,
                &mut total_capitalized_principal_cents,
                &mut total_set_aside_from_principal_cents,
                &mut amort_unapplied_int_credit,
                &mut total_forgiven_cents,
                &mut amort_paid_off,
                &mut paid_off_date,
                &mut amort_post_near_payoff,
                &mut bills,
                &bill_dates,
                &deferred_carried_after,
                &next_bill_carried_after,
                &at_end_carried_after,
                &is_io_bill,
                &amort_prin_timeline,
                &mut dated_fees,
            )?;
            if amort_paid_off && amort_settled_on.is_none() {
                amort_settled_on = paid_off_date;
            }
            apply_amort_cap_and_set_aside_up_to(
                *eff,
                false,
                &mut am_cap_idx,
                &mut am_sa_idx,
                &mut running_loan_principal,
                &mut amort_opening_int_remaining,
                &mut amort_fee_pushed_int,
                &mut set_aside_cents,
                &mut total_capitalized_principal_cents,
                &mut total_set_aside_from_principal_cents,
                &mut total_set_aside_from_interest_cents,
                &mut bills,
                &bill_dates,
                &mut dated_fees,
            )?;
            if running_loan_principal != prin_before_changes {
                amort_prin_timeline.push((*eff, running_loan_principal));
                let reclass_sd = refresh_io_bills(
                    &amort_prin_timeline,
                    Some(*eff),
                    true,
                    &mut bills,
                    &bill_dates,
                    &mut deferred_carried_after,
                    &mut next_bill_carried_after,
                    &mut at_end_carried_after,
                    &is_io_bill,
                    &period_anchor_days,
                )?;
                apply_io_reclass(
                    reclass_sd,
                    &mut amort_fee_pushed_int,
                    &mut amort_io_overpaid_credit,
                )?;
            }
            apply_re_age_up_to(
                *eff,
                &mut re_age_idx,
                &mut bills,
                &mut bill_dates,
                &mut deferred_carried_after,
                &mut next_bill_carried_after,
                &mut at_end_carried_after,
                &mut period_anchor_days,
                &mut is_io_bill,
                &mut warnings,
                post_last_bill_anchor,
                active_sm_pair,
            )?;

            let loan_prin_before = running_loan_principal;
            let active_buckets: Vec<String> = if !dep.apply_to.is_empty() {
                dep.apply_to.clone()
            } else if input.allocation_strategy == AllocationStrategy::CustomOrder {
                default_waterfall.clone()
            } else {
                vec!["FEES".into(), "INTEREST".into(), "PRINCIPAL".into()]
            };
            let is_principal_only = active_buckets.len() == 1 && active_buckets[0] == "PRINCIPAL";

            // Issue #75.3 & #183: Honor `earlyInstallments: ON_DUE_DATE` in AMORTIZED via `dep_queue`.
            let am_eff = *eff;
            if input.early_installments == EarlyInstallmentRule::OnDueDate && dep.apply_to.is_empty() {
                if let Some((bi, _)) = bills.iter().enumerate().find(|(_, b)| b.remaining_due_cents > 0) {
                    let next_due = bill_dates[bi].1;
                    if *eff < next_due && net_cash <= bills[bi].remaining_due_cents {
                        q.exec_date = next_due;
                        q.was_held = true;
                        park_deposit(&mut dep_queue, q);
                        continue;
                    }
                }
            }
            let eff = &am_eff;

            // Issue #150 (CALCULATION_SPEC steps 5 & 6): dated interestAdjustments apply BEFORE same-day deposits in AMORTIZED too.
            let prin_before_ia = running_loan_principal;
            apply_amort_int_adjs_up_to(
                *eff,
                &mut am_int_adj_idx,
                &mut amort_opening_int_remaining,
                &mut amort_unapplied_int_credit,
                &mut running_loan_principal,
                &mut amort_int_credit_to_prin,
                &mut amort_post_near_payoff,
                total_paid_prin_running,
                amort_fee_pushed_int,
                amort_io_overpaid_credit,
                amort_forgiven_prin,
                set_aside_cents,
                total_capitalized_principal_cents,
                total_set_aside_from_principal_cents,
                &bills,
                &bill_dates,
                &deferred_carried_after,
                &next_bill_carried_after,
                &at_end_carried_after,
                &dated_fees,
                &is_io_bill,
                &amort_prin_timeline,
            )?;
            if running_loan_principal != prin_before_ia {
                amort_prin_timeline.push((*eff, running_loan_principal));
                let reclass_ia = refresh_io_bills(
                    &amort_prin_timeline,
                    Some(*eff),
                    true,
                    &mut bills,
                    &bill_dates,
                    &mut deferred_carried_after,
                    &mut next_bill_carried_after,
                    &mut at_end_carried_after,
                    &is_io_bill,
                    &period_anchor_days,
                )?;
                apply_io_reclass(
                    reclass_ia,
                    &mut amort_fee_pushed_int,
                    &mut amort_io_overpaid_credit,
                )?;
            }
            let _ = try_close_amort_by_credit_on(
                *eff, &mut running_loan_principal, total_paid_prin_running,
                &mut amort_opening_int_remaining, &mut amort_fee_pushed_int,
                &mut amort_io_overpaid_credit, amort_forgiven_prin, amort_int_credit_to_prin,
                &mut set_aside_cents, total_capitalized_principal_cents,
                total_set_aside_from_principal_cents, &mut amort_unapplied_int_credit,
                &mut unused_interest_credit_cents, &mut amort_paid_off, &mut paid_off_date,
                &mut amort_settled_on, &mut amort_post_near_payoff, &mut bills, &bill_dates,
                &deferred_carried_after, &next_bill_carried_after, &at_end_carried_after,
                &dated_fees, &is_io_bill, &mut amort_prin_timeline, &mut accrual_lines, &mut warnings,
            )?;

            // Issue #135: Reopen a settled AMORTIZED loan when a later dated fee, interest adjustment, or advance arrives.
            if amort_paid_off
                && (sum_unpaid_fees_at(*eff, &bills, &bill_dates, &dated_fees)? > 0
                    || amort_post_near_payoff.is_some_and(|(_, p, i)| p > 0 || i > 0))
            {
                amort_paid_off = false;
                paid_off_date = None;
            }
            // Issue #30: If already paid off, any later payment is a pure overpayment!
            if amort_paid_off {
                total_overpayment_cents =
                    checked_add_i64(total_overpayment_cents, net_cash, "unallocatedOverpaymentCents")?;
                deposit_traces.push(DepositAllocationTrace {
                    deposit_id: dep.id.clone(),
                    effective_date: eff.to_iso(),
                    channel: dep.channel.clone(),
                    note: dep.note.clone(),
                    gross_amount_cents: dep.amount_cents,
                    refunded_cents: refunded_as_of,
                    net_applied_cents: 0,
                    excess_to_principal_cents: 0,
                    unallocated_excess_cents: net_cash,
                    allocated_fees_cents: 0,
                    allocated_interest_cents: 0,
                    allocated_principal_cents: 0,
                    loan_principal_before_cents: 0,
                    loan_principal_after_cents: 0,
                    bills_touched: Vec::new(),
                    bill_allocations: Vec::new(),
                    refunds: active_refunds_as_of,
                    active: dep.active && !returned_as_of,
                    applied_as_of_snapshot: true,
                    held_until_due_date: None,
                });
                continue;
            }

            // Issue #49: If already in post-near-payoff residual mode, settle remaining shortfall directly
            if let Some((np_d, mut np_prin, mut np_int)) = amort_post_near_payoff {
                if *eff > np_d && np_prin > 0 {
                    let (acc, _) = accrue_across_rates_and_anchors(
                        np_prin,
                        np_d,
                        *eff,
                        effective_base_rate_m,
                        &rate_overrides_m,
                        input.convention,
                        input.rounding_mode,
                        Some(effective_first_anchor),
                        &anchor_schedule.borrow(),
                        ppy_u32,
                        Some(&mut accrual_lines),
                        Some("Amortized post-near-payoff accrual"),
                    )?;
                    np_int = checked_add_i64(np_int, acc, "amortNpInt")?;
                }
                let mut remaining = net_cash;
                let mut dep_fees = 0i64;
                let mut dep_int = 0i64;
                let mut dep_prin = 0i64;
                let mut touched: Vec<u32> = Vec::new();
                let mut bill_allocs: Vec<DepositBillAllocation> = Vec::new();
                // Issue #150: Apply negative post-near-payoff interest credit on closing payoff.
                if !is_principal_only && (np_prin > 0 || set_aside_cents > 0) && np_int < 0 {
                    let np_fees = sum_unpaid_fees_at(*eff, &bills, &bill_dates, &dated_fees)?;
                    let np_prin_sa = checked_add_i64(np_prin, set_aside_cents, "amortNpPayoffNeed")?;
                    let raw_cr = -np_int;
                    let applied_cr = raw_cr.min(np_prin_sa);
                    let np_payoff_need = checked_add_i64(np_fees, np_prin_sa - applied_cr, "amortNpPayoffNeed")?;
                    let pays_all_np = active_buckets.iter().any(|b| b == "PRINCIPAL")
                        && (active_buckets.iter().any(|b| b == "FEES") || np_fees == 0);
                    if pays_all_np && net_cash >= np_payoff_need {
                        if raw_cr > applied_cr {
                            warnings.push(ServicingWarning {
                                code: "INTEREST_CREDIT_EXCEEDS_BALANCE".into(),
                                id: Some(dep.id.clone()),
                                date: Some(eff.to_iso()),
                                message: format!(
                                    "Unapplied interest credit ({}¢) exceeds remaining principal and set-aside ({}¢) on payoff date {}; {}¢ could not be applied against principal (record a cash refund if due).",
                                    raw_cr,
                                    np_prin_sa,
                                    eff.to_iso(),
                                    raw_cr - applied_cr
                                ),
                            });
                        }
                        if applied_cr > 0 {
                            unused_interest_credit_cents = checked_add_i64(
                                unused_interest_credit_cents,
                                applied_cr,
                                "unusedInterestCreditCents",
                            )?;
                            dep_int = checked_sub_i64(dep_int, applied_cr, "depositInterestCreditCents")?;
                            remaining = checked_add_i64(remaining, applied_cr, "amortNpCreditBudget")?;
                        }
                        np_int = 0;
                    }
                }
                for bucket in &active_buckets {
                    if remaining <= 0 {
                        break;
                    }
                    match bucket.as_str() {
                        "FEES" => {
                            for df in &mut dated_fees {
                                if remaining <= 0 {
                                    break;
                                }
                                if df.effective_date <= *eff && df.waived_date.is_none_or(|w| *eff < w) {
                                    let u = (df.amount_cents - df.paid_cents).max(0);
                                    let pf = remaining.min(u);
                                    if pf > 0 {
                                        remaining -= pf;
                                        df.paid_cents = checked_add_i64(df.paid_cents, pf, "datedFeePaidCents")?;
                                        df.paid_by.push(dep.id.clone());
                                        dep_fees = checked_add_i64(dep_fees, pf, "depositFeesCents")?;
                                    }
                                }
                            }
                            for (b, &(_, due_y)) in bills.iter_mut().zip(bill_dates.iter()) {
                                if remaining <= 0 {
                                    break;
                                }
                                if due_y <= *eff {
                                    let u = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                                    let pf = remaining.min(u);
                                    if pf > 0 {
                                        remaining -= pf;
                                        b.paid_fees_cents = checked_add_i64(b.paid_fees_cents, pf, "paidFeesCents")?;
                                        b.total_paid_cents = checked_add_i64(b.total_paid_cents, pf, "billTotalPaidCents")?;
                                        b.remaining_due_cents = (b.remaining_due_cents - pf).max(0);
                                        if let Some(ls) = b.payments.last_mut().filter(|s| s.deposit_id == dep.id) {
                                            ls.allocated_fees_cents = checked_add_i64(ls.allocated_fees_cents, pf, "sliceFeeCents")?;
                                            ls.total_cents = checked_add_i64(ls.total_cents, pf, "sliceTotalCents")?;
                                        } else {
                                            b.payments.push(BillPaymentSlice {
                                                deposit_id: dep.id.clone(),
                                                effective_date: eff.to_iso(),
                                                allocated_fees_cents: pf,
                                                allocated_interest_cents: 0,
                                                allocated_principal_cents: 0,
                                                total_cents: pf,
                                            });
                                        }
                                        b.split_payment = b.payments.len() > 1;
                                        dep_fees = checked_add_i64(dep_fees, pf, "depositFeesCents")?;
                                        if !touched.contains(&b.bill_no) {
                                            touched.push(b.bill_no);
                                        }
                                        bill_allocs.push(DepositBillAllocation {
                                            bill_no: b.bill_no,
                                            due_date: b.due_date.clone(),
                                            allocated_fees_cents: pf,
                                            allocated_interest_cents: 0,
                                            allocated_principal_cents: 0,
                                            total_cents: pf,
                                            bill_remaining_after_cents: b.remaining_due_cents,
                                        });
                                    }
                                }
                            }
                        }
                        "INTEREST" => {
                            let pi = remaining.min((np_int - amort_np_waiting).max(0));
                            np_int -= pi;
                            remaining -= pi;
                            dep_int = checked_add_i64(dep_int, pi, "depositInterestCents")?;
                        }
                        "PRINCIPAL" => {
                            let pp = remaining.min(np_prin);
                            np_prin -= pp;
                            let aside = (remaining - pp).min(set_aside_cents);
                            set_aside_cents -= aside;
                            remaining -= pp + aside;
                            dep_prin = checked_add_i64(dep_prin, pp + aside, "depositPrincipalCents")?;
                        }
                        _ => {}
                    }
                }
                if !is_principal_only
                    && remaining > 0
                    && np_prin == 0
                    && set_aside_cents == 0
                    && amort_np_waiting > 0
                    && active_buckets.iter().any(|b| b == "INTEREST")
                {
                    let pe = remaining.min(amort_np_waiting.min(np_int.max(0)));
                    amort_np_waiting -= pe;
                    np_int -= pe;
                    remaining -= pe;
                    dep_int = checked_add_i64(dep_int, pe, "depositInterestCents")?;
                }
                total_paid_prin_running =
                    checked_add_i64(total_paid_prin_running, dep_prin, "totalPaidPrincipalCents")?;
                running_loan_principal = np_prin;
                if dep_prin > 0 {
                    amort_prin_timeline.push((*eff, running_loan_principal));
                }
                total_overpayment_cents =
                    checked_add_i64(total_overpayment_cents, remaining, "unallocatedOverpaymentCents")?;
                let fees_left = sum_unpaid_fees_at(*eff, &bills, &bill_dates, &dated_fees)?;
                if np_prin == 0 && set_aside_cents == 0 && np_int <= 0 && fees_left == 0 {
                    amort_paid_off = true;
                    paid_off_date = Some(*eff);
                    amort_settled_on = Some(*eff);
                    amort_closing_deposits.push(dep.id.clone());
                    amort_post_near_payoff = Some((*eff, 0, 0));
                    amort_np_waiting = 0;
                    drop_bill_fees_after_payoff(&mut bills, &bill_dates, *eff, input.fees_count_toward_delinquency);
                    for (b, &(_, due_y)) in bills.iter_mut().zip(bill_dates.iter()) {
                        if due_y <= *eff {
                            b.remaining_due_cents = 0;
                            b.days_past_due = 0;
                            b.status = "PAID".into();
                        }
                    }
                } else {
                    amort_post_near_payoff = Some((*eff, np_prin, np_int));
                }
                deposit_traces.push(DepositAllocationTrace {
                    deposit_id: dep.id.clone(),
                    effective_date: eff.to_iso(),
                    channel: dep.channel.clone(),
                    note: dep.note.clone(),
                    gross_amount_cents: dep.amount_cents,
                    refunded_cents: refunded_as_of,
                    net_applied_cents: net_cash - remaining,
                    excess_to_principal_cents: 0,
                    unallocated_excess_cents: remaining,
                    allocated_fees_cents: dep_fees,
                    allocated_interest_cents: dep_int,
                    allocated_principal_cents: dep_prin,
                    loan_principal_before_cents: loan_prin_before,
                    loan_principal_after_cents: running_loan_principal,
                    bills_touched: touched,
                    bill_allocations: bill_allocs,
                    refunds: active_refunds_as_of,
                    active: dep.active && !returned_as_of,
                    applied_as_of_snapshot: true,
                    held_until_due_date: None,
                });
                continue;
            }

            // Issue #30, #49, #80: Check payment-date payoff quote BEFORE spreading over future bills!
            let payoff_on_eff = compute_amortized_payoff_as_of(
                &waived_skip_intervals.borrow(),
                *eff,
                schedule_start,
                opening_charged_through_cell.get(),
                opening_stub_opt,
                opening_split_opt,
            &opening_prepaid_periods.borrow(),
                initial_balance,
                amort_opening_int_remaining,
                amort_fee_pushed_int,
                amort_io_overpaid_credit,
                &bal_mods_as_of_snapshot,
                total_paid_prin_running,
                amort_forgiven_prin,
                amort_int_credit_to_prin,
                set_aside_cents,
                total_capitalized_principal_cents,
                total_set_aside_from_principal_cents,
                amort_unapplied_int_credit,
                &principal_moves.borrow(),
                &amort_refund_moves.borrow(),
                &bills,
                &bill_dates,
                &deferred_carried_after,
                &next_bill_carried_after,
                &at_end_carried_after,
                opening_deferred_int,
                opening_next_bill_int,
                opening_at_end_int,
                &dated_fees,
                effective_base_rate_m,
                &rate_overrides_m,
                input.convention,
                input.rounding_mode,
                effective_anchor_opt,
                &anchor_schedule.borrow(),
                ppy_u32,
                &is_io_bill,
                &amort_prin_timeline,
                None,
            )?;

            // A payment kept to some parts by `applyTo` pays the loan off only when nothing else is owed (#142).
            let fees_owed = sum_unpaid_fees_at(*eff, &bills, &bill_dates, &dated_fees)?;
            let pays = |part: &str| active_buckets.iter().any(|b| b == part);
            let pays_all = pays("PRINCIPAL")
                && (pays("INTEREST") || payoff_on_eff.total_unpaid_interest <= 0)
                && (pays("FEES") || fees_owed == 0);
            let amort_reb_eff = if !is_principal_only
                && pays_all
                && payoff_on_eff.payoff_total > 0
                && input.origination_fee_rebate_method != OriginationFeeRebateMethod::None
                && input.origination_fee_cents > 0
            {
                let all_due_y: Vec<Ymd> = bill_dates.iter().map(|&(_, d)| d).collect();
                calc_origination_fee_rebate(
                    input.origination_fee_rebate_method,
                    input.origination_fee_cents,
                    start,
                    all_due_y.last().copied(),
                    &all_due_y,
                    *eff,
                    input.rounding_mode,
                )?
                .min(payoff_on_eff.payoff_total)
            } else {
                0
            };
            if !is_principal_only
                && pays_all
                && payoff_on_eff.payoff_total > 0
                && net_cash >= payoff_on_eff.payoff_total - amort_reb_eff
            {
                // Settle early payoff cleanly ON `eff`: record exact quote fees, quote interest (net of unearned credit #80), and full remaining principal + set-aside!
                let mut dep_fees = 0i64;
                let mut touched: Vec<u32> = Vec::new();
                let mut bill_allocs: Vec<DepositBillAllocation> = Vec::new();
                for df in &mut dated_fees {
                    if df.effective_date <= *eff && df.waived_date.is_none_or(|w| *eff < w) {
                        let u = (df.amount_cents - df.paid_cents).max(0);
                        if u > 0 {
                            df.paid_cents = checked_add_i64(df.paid_cents, u, "datedFeePaidCents")?;
                            df.paid_by.push(dep.id.clone());
                            dep_fees = checked_add_i64(dep_fees, u, "depositFeesCents")?;
                        }
                    }
                }
                for (b, &(_, due_y)) in bills.iter_mut().zip(bill_dates.iter()) {
                    if due_y <= *eff {
                        let u = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                        if u > 0 {
                            b.paid_fees_cents = checked_add_i64(b.paid_fees_cents, u, "paidFeesCents")?;
                            b.total_paid_cents = checked_add_i64(b.total_paid_cents, u, "billTotalPaidCents")?;
                            dep_fees = checked_add_i64(dep_fees, u, "depositFeesCents")?;
                            touched.push(b.bill_no);
                            bill_allocs.push(DepositBillAllocation {
                                bill_no: b.bill_no,
                                due_date: b.due_date.clone(),
                                allocated_fees_cents: u,
                                allocated_interest_cents: 0,
                                allocated_principal_cents: 0,
                                total_cents: u,
                                bill_remaining_after_cents: 0,
                            });
                        }
                    }
                }
                let dep_int = checked_sub_i64(
                    checked_sub_i64(
                        payoff_on_eff.total_unpaid_interest,
                        payoff_on_eff.unearned_interest_paid,
                        "amortPayoffInterestCents",
                    )?,
                    payoff_on_eff.excess_int_credit,
                    "amortPayoffInterestCents",
                )?;
                if payoff_on_eff.unabsorbable_int_credit > 0 {
                    warnings.push(ServicingWarning {
                        code: "INTEREST_CREDIT_EXCEEDS_BALANCE".into(),
                        id: Some(dep.id.clone()),
                        date: Some(eff.to_iso()),
                        message: format!(
                            "Unapplied interest credit ({}¢) exceeds remaining principal and set-aside on payoff date {}; {}¢ could not be applied against principal (record a cash refund if due).",
                            payoff_on_eff.excess_int_credit + payoff_on_eff.unabsorbable_int_credit,
                            eff.to_iso(),
                            payoff_on_eff.unabsorbable_int_credit
                        ),
                    });
                }
                if payoff_on_eff.excess_int_credit > 0 {
                    unused_interest_credit_cents = checked_add_i64(
                        unused_interest_credit_cents,
                        payoff_on_eff.excess_int_credit,
                        "unusedInterestCreditCents",
                    )?;
                }
                let dep_prin_gross = checked_add_i64(
                    payoff_on_eff.real_rem_prin,
                    set_aside_cents,
                    "amortPayoffPrincipalCents",
                )?;
                let mut reb_left = amort_reb_eff;
                let reb_p = reb_left.min(dep_prin_gross);
                reb_left -= reb_p;
                let dep_prin = dep_prin_gross - reb_p;
                let dep_int_raw = dep_int;
                let reb_i = reb_left.min(dep_int_raw.max(0));
                let dep_int = dep_int_raw - reb_i;
                if amort_reb_eff > 0 {
                    settled_origination_fee_rebate_cents = amort_reb_eff;
                }
                set_aside_cents = 0;
                amort_opening_int_remaining = 0;
                amort_fee_pushed_int = 0;
                amort_io_overpaid_credit = 0;
                amort_unapplied_int_credit = 0;
                total_paid_prin_running =
                    checked_add_i64(total_paid_prin_running, dep_prin, "totalPaidPrincipalCents")?;
                running_loan_principal = 0;
                let settled_total = payoff_on_eff.payoff_total - amort_reb_eff;
                let remaining = net_cash - settled_total;
                total_overpayment_cents =
                    checked_add_i64(total_overpayment_cents, remaining, "unallocatedOverpaymentCents")?;
                amort_paid_off = true;
                paid_off_date = Some(*eff);
                amort_settled_on = Some(*eff);
                amort_closing_deposits.push(dep.id.clone());
                amort_post_near_payoff = Some((*eff, 0, 0));
                amort_np_waiting = 0;
                drop_bill_fees_after_payoff(&mut bills, &bill_dates, *eff, input.fees_count_toward_delinquency);

                // Issue #140: The closing payment goes on the bills it closes, oldest first, like every other payment.
                let mut int_left = dep_int.max(0);
                let mut cash_left = checked_add_i64(dep_int, dep_prin, "amortPayoffCashCents")?.max(0);
                for b in &mut bills {
                    let fee_in_total = if input.fees_count_toward_delinquency {
                        b.scheduled_fees_cents
                    } else {
                        0
                    };
                    let room = (b.total_due_cents - fee_in_total - b.paid_interest_cents - b.paid_principal_cents)
                        .clamp(0, b.remaining_due_cents);
                    let spent = cash_left.min(room);
                    if spent <= 0 {
                        continue;
                    }
                    let pi = int_left.min(spent);
                    let pp = spent - pi;
                    int_left -= pi;
                    cash_left -= spent;
                    b.paid_interest_cents = checked_add_i64(b.paid_interest_cents, pi, "paidInterestCents")?;
                    b.paid_principal_cents = checked_add_i64(b.paid_principal_cents, pp, "paidPrincipalCents")?;
                    b.total_paid_cents = checked_add_i64(b.total_paid_cents, spent, "billTotalPaidCents")?;
                    b.remaining_due_cents = (b.remaining_due_cents - spent).max(0);
                    match bill_allocs.iter_mut().find(|a| a.bill_no == b.bill_no) {
                        Some(a) => {
                            a.allocated_interest_cents = pi;
                            a.allocated_principal_cents = pp;
                            a.total_cents = checked_add_i64(a.total_cents, spent, "billAllocTotalCents")?;
                            a.bill_remaining_after_cents = b.remaining_due_cents;
                        }
                        None => {
                            touched.push(b.bill_no);
                            bill_allocs.push(DepositBillAllocation {
                                bill_no: b.bill_no,
                                due_date: b.due_date.clone(),
                                allocated_fees_cents: 0,
                                allocated_interest_cents: pi,
                                allocated_principal_cents: pp,
                                total_cents: spent,
                                bill_remaining_after_cents: b.remaining_due_cents,
                            });
                        }
                    }
                }
                for a in &bill_allocs {
                    if let Some(b) = bills.iter_mut().find(|b| b.bill_no == a.bill_no) {
                        b.payments.push(BillPaymentSlice {
                            deposit_id: dep.id.clone(),
                            effective_date: eff.to_iso(),
                            allocated_fees_cents: a.allocated_fees_cents,
                            allocated_interest_cents: a.allocated_interest_cents,
                            allocated_principal_cents: a.allocated_principal_cents,
                            total_cents: a.total_cents,
                        });
                        b.split_payment = b.payments.len() > 1;
                    }
                }

                // Close bills due on or before payoff date without mutating scheduled principal
                for (b, &(_, due_y)) in bills.iter_mut().zip(bill_dates.iter()) {
                    if due_y <= *eff {
                        b.remaining_due_cents = 0;
                        b.days_past_due = 0;
                        b.status = "PAID".into();
                    }
                }

                deposit_traces.push(DepositAllocationTrace {
                    deposit_id: dep.id.clone(),
                    effective_date: eff.to_iso(),
                    channel: dep.channel.clone(),
                    note: dep.note.clone(),
                    gross_amount_cents: dep.amount_cents,
                    refunded_cents: refunded_as_of,
                    net_applied_cents: settled_total,
                    excess_to_principal_cents: 0,
                    unallocated_excess_cents: remaining,
                    allocated_fees_cents: dep_fees,
                    allocated_interest_cents: dep_int,
                    allocated_principal_cents: dep_prin,
                    loan_principal_before_cents: loan_prin_before,
                    loan_principal_after_cents: 0,
                    bills_touched: touched,
                    bill_allocations: bill_allocs,
                    refunds: active_refunds_as_of,
                    active: dep.active && !returned_as_of,
                    applied_as_of_snapshot: true,
                    held_until_due_date: None,
                });
                continue;
            }

            // Issue #49 Rule 2 (near-payoff on AMORTIZED) & #141/#142/#179:
            // After the last due date no bill is left for the days since then, so every payment settles them on its own day.
            // Before the last due date, a payment that does not exceed the open bills it covers (due bills if any, else the
            // next open future bill) is an ordinary payment as long as a later bill still carries principal.
            let near_payoff_need =
                checked_add_i64(payoff_on_eff.effective_rem_prin, set_aside_cents, "amortNearPayoffNeed")?;
            let mut due_open_bills = 0i64;
            let mut due_open_prin = 0i64;
            for (b, &(_, due_y)) in bills.iter().zip(bill_dates.iter()) {
                if due_y <= *eff && b.remaining_due_cents > 0 {
                    let fees_in_bill = if input.fees_count_toward_delinquency {
                        (b.scheduled_fees_cents - b.paid_fees_cents).max(0)
                    } else {
                        0
                    };
                    due_open_bills = checked_add_i64(
                        due_open_bills,
                        (b.remaining_due_cents - fees_in_bill).max(0),
                        "amortDueOpenCents",
                    )?;
                    due_open_prin = checked_add_i64(
                        due_open_prin,
                        (b.scheduled_principal_cents - b.paid_principal_cents).max(0),
                        "amortDueOpenPrincipalCents",
                    )?;
                }
            }
            let (covered_open, covered_prin) = if due_open_bills > 0 {
                let open = checked_add_i64(
                    checked_add_i64(fees_owed, amort_opening_int_remaining.max(0), "amortCoveredOpen")?,
                    due_open_bills,
                    "amortCoveredOpen",
                )?;
                (open, due_open_prin)
            } else if let Some((nb, _)) = bills
                .iter()
                .zip(bill_dates.iter())
                .find(|(b, &(_, due_y))| due_y > *eff && b.remaining_due_cents > 0)
            {
                let fees_in_next = if input.fees_count_toward_delinquency {
                    (nb.scheduled_fees_cents - nb.paid_fees_cents).max(0)
                } else {
                    0
                };
                let open = checked_add_i64(
                    checked_add_i64(fees_owed, amort_opening_int_remaining.max(0), "amortCoveredOpen")?,
                    (nb.remaining_due_cents - fees_in_next).max(0),
                    "amortCoveredOpen",
                )?;
                let np_prin = (nb.scheduled_principal_cents - nb.paid_principal_cents).max(0);
                (open, np_prin)
            } else {
                let open = checked_add_i64(fees_owed, amort_opening_int_remaining.max(0), "amortCoveredOpen")?;
                (open, 0)
            };
            let near_payoff = pays("PRINCIPAL")
                && net_cash >= near_payoff_need
                && (net_cash > covered_open || covered_prin >= near_payoff_need);
            let after_last_due = bill_dates.last().is_some_and(|&(_, last)| *eff > last)
                && (pays("INTEREST") || pays("PRINCIPAL"));
            if !is_principal_only
                && payoff_on_eff.effective_rem_prin > 0
                && (near_payoff || after_last_due)
            {
                // `AT_END` interest waits until the principal is paid: it comes last, and bears no interest (#128).
                let waiting = bill_dates
                    .iter()
                    .rposition(|&(_, d)| d <= *eff)
                    .map_or(opening_at_end_int, |li| at_end_carried_after.get(li).copied().unwrap_or(0))
                    .min(payoff_on_eff.total_unpaid_interest);
                // A near payoff pays the fees and interest to this day first (#49); otherwise the payment's own order counts (#141).
                let mut order: Vec<&str> = active_buckets.iter().map(String::as_str).collect();
                if near_payoff {
                    order.sort_unstable(); // FEES, INTEREST, PRINCIPAL
                }
                let (mut remaining, mut int_due, mut dep_prin) = (0i64, 0i64, 0i64);
                let mut after_parts = net_cash;
                for part in order {
                    let (owed, cash) = match part {
                        "FEES" => (fees_owed, &mut remaining),
                        "INTEREST" => (payoff_on_eff.total_unpaid_interest - waiting, &mut int_due),
                        _ => (payoff_on_eff.effective_rem_prin + set_aside_cents, &mut dep_prin),
                    };
                    *cash = after_parts.min(owed.max(0));
                    after_parts -= *cash;
                }
                let mut dep_fees = 0i64;
                let mut touched: Vec<u32> = Vec::new();
                let mut bill_allocs: Vec<DepositBillAllocation> = Vec::new();
                for df in &mut dated_fees {
                    if remaining <= 0 {
                        break;
                    }
                    if df.effective_date <= *eff && df.waived_date.is_none_or(|w| *eff < w) {
                        let u = (df.amount_cents - df.paid_cents).max(0);
                        let pf = remaining.min(u);
                        if pf > 0 {
                            remaining -= pf;
                            df.paid_cents = checked_add_i64(df.paid_cents, pf, "datedFeePaidCents")?;
                            df.paid_by.push(dep.id.clone());
                            dep_fees = checked_add_i64(dep_fees, pf, "depositFeesCents")?;
                        }
                    }
                }
                for (b, &(_, due_y)) in bills.iter_mut().zip(bill_dates.iter()) {
                    if remaining <= 0 {
                        break;
                    }
                    if due_y <= *eff {
                        let u = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                        let pf = remaining.min(u);
                        if pf > 0 {
                            remaining -= pf;
                            b.paid_fees_cents = checked_add_i64(b.paid_fees_cents, pf, "paidFeesCents")?;
                            b.total_paid_cents = checked_add_i64(b.total_paid_cents, pf, "billTotalPaidCents")?;
                            b.remaining_due_cents = (b.remaining_due_cents - pf).max(0);
                            if let Some(ls) = b.payments.last_mut().filter(|s| s.deposit_id == dep.id) {
                                ls.allocated_fees_cents = checked_add_i64(ls.allocated_fees_cents, pf, "sliceFeeCents")?;
                                ls.total_cents = checked_add_i64(ls.total_cents, pf, "sliceTotalCents")?;
                            } else {
                                b.payments.push(BillPaymentSlice {
                                    deposit_id: dep.id.clone(),
                                    effective_date: eff.to_iso(),
                                    allocated_fees_cents: pf,
                                    allocated_interest_cents: 0,
                                    allocated_principal_cents: 0,
                                    total_cents: pf,
                                });
                            }
                            b.split_payment = b.payments.len() > 1;
                            dep_fees = checked_add_i64(dep_fees, pf, "depositFeesCents")?;
                            touched.push(b.bill_no);
                            bill_allocs.push(DepositBillAllocation {
                                bill_no: b.bill_no,
                                due_date: b.due_date.clone(),
                                allocated_fees_cents: pf,
                                allocated_interest_cents: 0,
                                allocated_principal_cents: 0,
                                total_cents: pf,
                                bill_remaining_after_cents: b.remaining_due_cents,
                            });
                        }
                    }
                }
                remaining = after_parts;
                let waiting_paid = if pays("INTEREST") { remaining.min(waiting) } else { 0 };
                remaining -= waiting_paid;
                amort_np_waiting = waiting - waiting_paid;
                let dep_int_cash = checked_add_i64(int_due, waiting_paid, "depositInterestCents")?;
                let unearned_applied = checked_sub_i64(
                    payoff_on_eff.real_rem_prin,
                    payoff_on_eff.effective_rem_prin,
                    "amortNpUnearned",
                )?
                .max(0);
                let dep_int = checked_sub_i64(dep_int_cash, unearned_applied, "depositInterestCents")?;
                let dep_prin_total = checked_add_i64(dep_prin, unearned_applied, "depositPrincipalCents")?;
                let rem_int_after = if payoff_on_eff.excess_int_credit > 0 && dep_int_cash == 0 {
                    -checked_add_i64(
                        payoff_on_eff.excess_int_credit,
                        payoff_on_eff.unabsorbable_int_credit,
                        "amortNpInt",
                    )?
                } else {
                    (payoff_on_eff.total_unpaid_interest - dep_int_cash).max(0)
                };
                set_aside_cents -= (dep_prin - payoff_on_eff.effective_rem_prin).max(0);
                let rem_prin_after = (payoff_on_eff.effective_rem_prin - dep_prin).max(0);
                amort_opening_int_remaining = 0;
                amort_fee_pushed_int = 0;
                amort_io_overpaid_credit = 0;
                amort_unapplied_int_credit = 0;
                total_paid_prin_running =
                    checked_add_i64(total_paid_prin_running, dep_prin_total, "totalPaidPrincipalCents")?;
                running_loan_principal = rem_prin_after;
                if dep_prin_total > 0 {
                    amort_prin_timeline.push((*eff, running_loan_principal));
                }
                amort_post_near_payoff = Some((*eff, rem_prin_after, rem_int_after));
                amort_closing_deposits.push(dep.id.clone());
                accrual_lines.push(AccrualStretchLine {
                    from_date: eff.to_iso(),
                    to_date: eff.to_iso(),
                    days: 0,
                    principal_cents: rem_prin_after,
                    annual_rate_bps: (rate_timeline.effective_rate_at(*eff) + 50) / 100,
                    annual_rate_pct: Some((rate_timeline.effective_rate_at(*eff) as f64) / 10_000.0),
                    convention: input.convention,
                    interest_cents: 0,
                    note: Some("Amortized near-payoff settlement".into()),
                });

                // Issue #73.1: Spread near-payoff interest & principal onto due bills so paid/remaining stay conserved!
                let mut rem_int_for_bills = dep_int_cash;
                let mut rem_prin_for_bills = dep_prin;
                for (b, &(_, due_y)) in bills.iter_mut().zip(bill_dates.iter()) {
                    if due_y > *eff || b.remaining_due_cents <= 0 {
                        continue;
                    }
                    let i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                    let pi = rem_int_for_bills.min(i_rem).min(b.remaining_due_cents);
                    rem_int_for_bills -= pi;
                    let rem_after_i = (b.remaining_due_cents - pi).max(0);
                    let p_rem = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                    let pp = rem_prin_for_bills.min(p_rem).min(rem_after_i);
                    rem_prin_for_bills -= pp;
                    let spent = checked_add_i64(pi, pp, "nearPayoffBillSpent")?;
                    if spent > 0 {
                        b.paid_interest_cents = checked_add_i64(b.paid_interest_cents, pi, "paidInterestCents")?;
                        b.paid_principal_cents = checked_add_i64(b.paid_principal_cents, pp, "paidPrincipalCents")?;
                        b.total_paid_cents = checked_add_i64(b.total_paid_cents, spent, "billTotalPaidCents")?;
                        b.remaining_due_cents = (b.remaining_due_cents - spent).max(0);
                        if let Some(last_s) = b.payments.last_mut().filter(|s| s.deposit_id == dep.id) {
                            last_s.allocated_interest_cents =
                                checked_add_i64(last_s.allocated_interest_cents, pi, "sliceInt")?;
                            last_s.allocated_principal_cents =
                                checked_add_i64(last_s.allocated_principal_cents, pp, "slicePrin")?;
                            last_s.total_cents = checked_add_i64(last_s.total_cents, spent, "sliceTot")?;
                        } else {
                            b.payments.push(BillPaymentSlice {
                                deposit_id: dep.id.clone(),
                                effective_date: eff.to_iso(),
                                allocated_fees_cents: 0,
                                allocated_interest_cents: pi,
                                allocated_principal_cents: pp,
                                total_cents: spent,
                            });
                        }
                        if !touched.contains(&b.bill_no) {
                            touched.push(b.bill_no);
                        }
                        if let Some(ex) = bill_allocs.iter_mut().find(|a| a.bill_no == b.bill_no) {
                            ex.allocated_interest_cents =
                                checked_add_i64(ex.allocated_interest_cents, pi, "baInt")?;
                            ex.allocated_principal_cents =
                                checked_add_i64(ex.allocated_principal_cents, pp, "baPrin")?;
                            ex.total_cents = checked_add_i64(ex.total_cents, spent, "baTot")?;
                            ex.bill_remaining_after_cents = b.remaining_due_cents;
                        } else {
                            bill_allocs.push(DepositBillAllocation {
                                bill_no: b.bill_no,
                                due_date: b.due_date.clone(),
                                allocated_fees_cents: 0,
                                allocated_interest_cents: pi,
                                allocated_principal_cents: pp,
                                total_cents: spent,
                                bill_remaining_after_cents: b.remaining_due_cents,
                            });
                        }
                    }
                    if b.remaining_due_cents == 0 {
                        b.days_past_due = 0;
                        b.status = "PAID".into();
                    }
                }

                // #141: Money that `applyTo` keeps from what is still owed is left over, as in every other branch.
                total_overpayment_cents =
                    checked_add_i64(total_overpayment_cents, remaining, "unallocatedOverpaymentCents")?;
                deposit_traces.push(DepositAllocationTrace {
                    deposit_id: dep.id.clone(),
                    effective_date: eff.to_iso(),
                    channel: dep.channel.clone(),
                    note: dep.note.clone(),
                    gross_amount_cents: dep.amount_cents,
                    refunded_cents: refunded_as_of,
                    net_applied_cents: net_cash - remaining,
                    excess_to_principal_cents: 0,
                    unallocated_excess_cents: remaining,
                    allocated_fees_cents: dep_fees,
                    allocated_interest_cents: dep_int,
                    allocated_principal_cents: dep_prin_total,
                    loan_principal_before_cents: loan_prin_before,
                    loan_principal_after_cents: running_loan_principal,
                    bills_touched: touched,
                    bill_allocations: bill_allocs,
                    refunds: active_refunds_as_of,
                    active: dep.active && !returned_as_of,
                    applied_as_of_snapshot: true,
                    held_until_due_date: None,
                });
                continue;
            }

            let bill_rem_before: Vec<i64> = bills.iter().map(|b| b.remaining_due_cents).collect();
            let mut remaining = net_cash;
            let mut dep_fees = 0i64;
            let mut dep_int = 0i64;
            let mut dep_prin = 0i64;
            let mut touched: Vec<u32> = Vec::new();
            let mut bill_allocs: Vec<DepositBillAllocation> = Vec::new();

            if is_principal_only {
                let pp = remaining.min(running_loan_principal);
                remaining -= pp;
                dep_prin = pp;
                if pp > 0 {
                    amort_paid_ahead.borrow_mut().push((*eff, -pp));
                }
                total_paid_prin_running =
                    checked_add_i64(total_paid_prin_running, dep_prin, "totalPaidPrincipalCents")?;
                running_loan_principal = (running_loan_principal - dep_prin).max(0);
                if dep_prin > 0 {
                    amort_prin_timeline.push((*eff, running_loan_principal));
                    let reclass_po = refresh_io_bills(
                        &amort_prin_timeline,
                        Some(*eff),
                        true,
                        &mut bills,
                        &bill_dates,
                        &mut deferred_carried_after,
                        &mut next_bill_carried_after,
                        &mut at_end_carried_after,
                        &is_io_bill,
                        &period_anchor_days,
                    )?;
                    apply_io_reclass(
                        reclass_po,
                        &mut amort_fee_pushed_int,
                        &mut amort_io_overpaid_credit,
                    )?;
                }
                let principal_gone = running_loan_principal == 0 && set_aside_cents == 0;
                let past_last_due = bill_dates.last().is_some_and(|&(_, last)| *eff > last);
                if dep_prin > 0 && (principal_gone || past_last_due) {
                    // No balance is left to charge interest on, so no later bill may add any (#127).
                    // After the last due date the interest to this day stays owed, on the balance there was until now (#141).
                    // Interest paid ahead for later bills is refunded to unallocated overpayment.
                    let int_left = checked_sub_i64(
                        payoff_on_eff.total_unpaid_interest,
                        payoff_on_eff.unearned_interest_paid,
                        "amortInterestAfterPrincipal",
                    )?;
                    dep_int = int_left.min(0);
                    remaining = checked_sub_i64(remaining, dep_int, "unallocatedOverpaymentCents")?;
                    amort_opening_int_remaining = 0;
                    amort_fee_pushed_int = 0;
                    amort_io_overpaid_credit = 0;
                    amort_unapplied_int_credit = 0;
                    let fees_left = sum_unpaid_fees_at(*eff, &bills, &bill_dates, &dated_fees)?;
                    if principal_gone && int_left <= 0 && fees_left == 0 {
                        amort_paid_off = true;
                        paid_off_date = Some(*eff);
                        amort_settled_on = Some(*eff);
                        amort_closing_deposits.push(dep.id.clone());
                        amort_post_near_payoff = Some((*eff, 0, 0));
                        amort_np_waiting = 0;
                        drop_bill_fees_after_payoff(&mut bills, &bill_dates, *eff, input.fees_count_toward_delinquency);
                        for (b, &(_, due_y)) in bills.iter_mut().zip(bill_dates.iter()) {
                            if due_y <= *eff {
                                b.remaining_due_cents = 0;
                                b.days_past_due = 0;
                                b.status = "PAID".into();
                            }
                        }
                    } else {
                        let int_owed = int_left.max(0);
                        amort_np_waiting = bill_dates
                            .iter()
                            .rposition(|&(_, d)| d <= *eff)
                            .map_or(opening_at_end_int, |li| at_end_carried_after.get(li).copied().unwrap_or(0))
                            .min(int_owed);
                        amort_post_near_payoff = Some((*eff, running_loan_principal, int_owed));
                        accrual_lines.push(AccrualStretchLine {
                            from_date: eff.to_iso(),
                            to_date: eff.to_iso(),
                            days: 0,
                            principal_cents: running_loan_principal,
                            annual_rate_bps: (rate_timeline.effective_rate_at(*eff) + 50) / 100,
                            annual_rate_pct: Some((rate_timeline.effective_rate_at(*eff) as f64) / 10_000.0),
                            convention: input.convention,
                            interest_cents: 0,
                            note: Some("Amortized near-payoff settlement".into()),
                        });
                    }
                }
                total_overpayment_cents =
                    checked_add_i64(total_overpayment_cents, remaining, "unallocatedOverpaymentCents")?;
                deposit_traces.push(DepositAllocationTrace {
                    deposit_id: dep.id.clone(),
                    effective_date: eff.to_iso(),
                    channel: dep.channel.clone(),
                    note: dep.note.clone(),
                    gross_amount_cents: dep.amount_cents,
                    refunded_cents: refunded_as_of,
                    net_applied_cents: checked_add_i64(dep_prin, dep_int, "netAppliedCents")?,
                    excess_to_principal_cents: dep_prin,
                    unallocated_excess_cents: remaining,
                    allocated_fees_cents: 0,
                    allocated_interest_cents: dep_int,
                    allocated_principal_cents: dep_prin,
                    loan_principal_before_cents: loan_prin_before,
                    loan_principal_after_cents: running_loan_principal,
                    bills_touched: Vec::new(),
                    bill_allocations: Vec::new(),
                    refunds: active_refunds_as_of,
                    active: dep.active && !returned_as_of,
                    applied_as_of_snapshot: true,
                    held_until_due_date: None,
                });
                continue;
            }

            // Pay dated fees owed on or before `eff` first when FEES precedes other buckets (#33)
            let fees_first = active_buckets.first().is_some_and(|b| b == "FEES");
            let mut dated_fees_paid_before_bills = 0i64;
            if fees_first {
                for df in &mut dated_fees {
                    if remaining <= 0 {
                        break;
                    }
                    if df.effective_date <= *eff && df.waived_date.is_none_or(|w| *eff < w) {
                        let fee_due = (df.amount_cents - df.paid_cents).max(0);
                        let pf = remaining.min(fee_due);
                        if pf > 0 {
                            remaining -= pf;
                            df.paid_cents = checked_add_i64(df.paid_cents, pf, "datedFeePaidCents")?;
                            df.paid_by.push(dep.id.clone());
                            dep_fees = checked_add_i64(dep_fees, pf, "depositFeesCents")?;
                            dated_fees_paid_before_bills =
                                checked_add_i64(dated_fees_paid_before_bills, pf, "datedFeePaidCents")?;
                        }
                    }
                }
            }

            // Pay opening unpaid interest (#35) / added interest (#167) if any
            let mut added_interest_paid_before_bills = 0i64;
            if amort_opening_int_remaining > 0 && remaining > 0 && active_buckets.iter().any(|b| b == "INTEREST") {
                let pi = remaining.min(amort_opening_int_remaining);
                amort_opening_int_remaining -= pi;
                remaining -= pi;
                dep_int = checked_add_i64(dep_int, pi, "depositInterestCents")?;
                added_interest_paid_before_bills = pi;
            }

            let paid_on = eff.to_iso();
            let dep_excess_to_prin = match dep.excess_to {
                Some(DepositExcessPolicy::Principal) => true,
                Some(DepositExcessPolicy::NextBills) => false,
                None => input.convert_excess_to_principal,
            };

            if input.waterfall_scope == Some(WaterfallScope::AllDueBills) {
                // Issue #36 / Loan B3: vertical processing across all bills due <= eff (or next open bill if paying early)
                let mut due_indices: Vec<usize> = (0..bills.len())
                    .filter(|&i| {
                        bills[i].remaining_due_cents > 0 && bills[i].due_date.as_str() <= paid_on.as_str()
                    })
                    .collect();
                if due_indices.is_empty() {
                    if let Some(first_unpaid) = (0..bills.len()).find(|&i| bills[i].remaining_due_cents > 0) {
                        due_indices.push(first_unpaid);
                    }
                }
                // Issue #50 & #172: apply unapplied interest credit only to due bills (`due_date <= *eff`)
                // so credits never get dumped onto unopened future bills before they are earned.
                if amort_unapplied_int_credit > 0 {
                    for &bi in &due_indices {
                        if amort_unapplied_int_credit <= 0 {
                            break;
                        }
                        if bill_dates[bi].1 > *eff {
                            continue;
                        }
                        let b = &mut bills[bi];
                        let i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                        let credit = amort_unapplied_int_credit.min(i_rem);
                        if credit > 0 {
                            b.scheduled_interest_cents -= credit;
                            b.scheduled_principal_cents =
                                checked_add_i64(b.scheduled_principal_cents, credit, "schedPrin")?;
                            amort_unapplied_int_credit -= credit;
                        }
                    }
                }
                let mut per_bill_spent: HashMap<usize, (i64, i64, i64)> = HashMap::new();
                // #181: All due bills together first. What is left pays the next bills one at a time,
                // as with `PER_BILL`, unless excess goes to principal.
                // NOTE: Unapplied interest credit above (#50, #172) remains scoped strictly to due bills.
                let mut groups: Vec<Vec<usize>> = vec![due_indices.clone()];
                if !dep_excess_to_prin {
                    let later = (0..bills.len())
                        .filter(|i| bills[*i].remaining_due_cents > 0 && !due_indices.contains(i))
                        .map(|i| vec![i]);
                    groups.extend(later);
                }
                due_indices = groups.concat();
                for (group, bucket) in groups
                    .iter()
                    .flat_map(|g| active_buckets.iter().map(move |b| (g, b)))
                {
                    if remaining <= 0 {
                        break;
                    }
                    for &bi in group {
                        if remaining <= 0 {
                            break;
                        }
                        let skip_unopened_fee = bucket == "FEES"
                            && bill_dates[bi].0 > *eff
                            && (fees_only(dep) || bills[..bi].iter().any(|p| p.remaining_due_cents > 0));
                        if skip_unopened_fee {
                            continue;
                        }
                        let b = &mut bills[bi];
                        let entry = per_bill_spent.entry(bi).or_insert((0, 0, 0));
                        match bucket.as_str() {
                            "FEES" => {
                                let due = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                                let pay = remaining.min(due);
                                if pay > 0 {
                                    b.paid_fees_cents = checked_add_i64(b.paid_fees_cents, pay, "paidFeesCents")?;
                                    b.total_paid_cents = checked_add_i64(b.total_paid_cents, pay, "billTotalPaidCents")?;
                                    b.remaining_due_cents = (b.remaining_due_cents - pay).max(0);
                                    entry.0 += pay;
                                    dep_fees = checked_add_i64(dep_fees, pay, "depositFeesCents")?;
                                    remaining -= pay;
                                }
                            }
                            "INTEREST" => {
                                let due = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                                let cap = if input.fees_count_toward_delinquency {
                                    due
                                } else {
                                    due.min(b.remaining_due_cents)
                                };
                                let pay = remaining.min(cap);
                                if pay > 0 {
                                    b.paid_interest_cents = checked_add_i64(b.paid_interest_cents, pay, "paidInterestCents")?;
                                    b.total_paid_cents = checked_add_i64(b.total_paid_cents, pay, "billTotalPaidCents")?;
                                    b.remaining_due_cents = (b.remaining_due_cents - pay).max(0);
                                    entry.1 += pay;
                                    dep_int = checked_add_i64(dep_int, pay, "depositInterestCents")?;
                                    remaining -= pay;
                                }
                            }
                            "PRINCIPAL" => {
                                let due = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                                let cap = if input.fees_count_toward_delinquency {
                                    due
                                } else {
                                    due.min(b.remaining_due_cents)
                                };
                                let pay = remaining.min(cap);
                                if pay > 0 {
                                    b.paid_principal_cents = checked_add_i64(b.paid_principal_cents, pay, "paidPrincipalCents")?;
                                    b.total_paid_cents = checked_add_i64(b.total_paid_cents, pay, "billTotalPaidCents")?;
                                    b.remaining_due_cents = (b.remaining_due_cents - pay).max(0);
                                    entry.2 += pay;
                                    dep_prin = checked_add_i64(dep_prin, pay, "depositPrincipalCents")?;
                                    remaining -= pay;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                for &bi in &due_indices {
                    if let Some(&(pf, pi, pp)) = per_bill_spent.get(&bi) {
                        let spent = pf + pi + pp;
                        if spent > 0 {
                            let b = &mut bills[bi];
                            b.payments.push(BillPaymentSlice {
                                deposit_id: dep.id.clone(),
                                effective_date: eff.to_iso(),
                                allocated_fees_cents: pf,
                                allocated_interest_cents: pi,
                                allocated_principal_cents: pp,
                                total_cents: spent,
                            });
                            touched.push(b.bill_no);
                            bill_allocs.push(DepositBillAllocation {
                                bill_no: b.bill_no,
                                due_date: b.due_date.clone(),
                                allocated_fees_cents: pf,
                                allocated_interest_cents: pi,
                                allocated_principal_cents: pp,
                                total_cents: spent,
                                bill_remaining_after_cents: b.remaining_due_cents,
                            });
                        }
                    }
                }
                let pushed_v = credit_dated_fee_gaps(
                    &dep.id,
                    *eff,
                    net_cash,
                    if fees_only(dep) { 0 } else { dated_fees_paid_before_bills },
                    if fees_only(dep) { 0 } else { added_interest_paid_before_bills },
                    &bill_rem_before,
                    &due_indices,
                    &mut bills,
                    &bill_dates,
                )?;
                if pushed_v > 0 {
                    let off_io = pushed_v.min(amort_io_overpaid_credit);
                    amort_io_overpaid_credit -= off_io;
                    amort_fee_pushed_int = checked_add_i64(
                        amort_fee_pushed_int,
                        pushed_v - off_io,
                        "amortFeePushedInt",
                    )?;
                }
            } else {
                // Horizontal PER_BILL processing (with Issue #29 & Issue #31 payment-date cutoffs!)
                let open_indices: Vec<usize> = match input.allocation_strategy {
                    AllocationStrategy::Fifo | AllocationStrategy::CustomOrder => {
                        bills_covered(&bills, &bill_dates, *eff, dep_excess_to_prin)
                    }
                    AllocationStrategy::Lifo => {
                        // Issue #31: compare against payment date `paid_on`, NEVER `snapshot_date`
                        let mut due_now: Vec<usize> = (0..bills.len())
                            .filter(|&i| {
                                bills[i].remaining_due_cents > 0
                                    && bills[i].due_date.as_str() <= paid_on.as_str()
                            })
                            .rev()
                            .collect();
                        let mut future: Vec<usize> = (0..bills.len())
                            .filter(|&i| {
                                bills[i].remaining_due_cents > 0
                                    && bills[i].due_date.as_str() > paid_on.as_str()
                            })
                            .collect();
                        due_now.append(&mut future);
                        due_now
                    }
                    AllocationStrategy::EqualDistribution => (0..bills.len())
                        .filter(|&i| {
                            bills[i].remaining_due_cents > 0
                                && bills[i].due_date.as_str() <= paid_on.as_str()
                        })
                        .collect(),
                };

                if input.allocation_strategy == AllocationStrategy::EqualDistribution && !open_indices.is_empty() {
                    if amort_unapplied_int_credit > 0 {
                        for &bi in &open_indices {
                            if amort_unapplied_int_credit <= 0 {
                                break;
                            }
                            if bill_dates[bi].1 > *eff {
                                continue;
                            }
                            let b = &mut bills[bi];
                            let i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                            let credit = amort_unapplied_int_credit.min(i_rem);
                            if credit > 0 {
                                b.scheduled_interest_cents -= credit;
                                b.scheduled_principal_cents =
                                    checked_add_i64(b.scheduled_principal_cents, credit, "schedPrin")?;
                                amort_unapplied_int_credit -= credit;
                            }
                        }
                    }
                    let n = open_indices.len() as i64;
                    let share = remaining / n;
                    let mut extra = remaining % n;
                    for &bi in &open_indices {
                        let mut budget = share + if extra > 0 { extra -= 1; 1 } else { 0 };
                        let b = &mut bills[bi];
                        let mut bill_cap = b.remaining_due_cents;
                        let f_rem = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                        let i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                        let p_rem = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                        let pf = budget.min(f_rem);
                        budget -= pf;
                        bill_cap = (bill_cap - pf).max(0);
                        let pi = budget.min(i_rem).min(if input.fees_count_toward_delinquency { i_rem } else { bill_cap });
                        budget -= pi;
                        bill_cap = (bill_cap - pi).max(0);
                        let pp = budget.min(p_rem).min(if input.fees_count_toward_delinquency { p_rem } else { bill_cap });
                        let spent = pf + pi + pp;
                        if spent > 0 {
                            b.paid_fees_cents += pf;
                            b.paid_interest_cents += pi;
                            b.paid_principal_cents += pp;
                            b.total_paid_cents += spent;
                            b.remaining_due_cents = (b.remaining_due_cents - spent).max(0);
                            b.payments.push(BillPaymentSlice {
                                deposit_id: dep.id.clone(),
                                effective_date: eff.to_iso(),
                                allocated_fees_cents: pf,
                                allocated_interest_cents: pi,
                                allocated_principal_cents: pp,
                                total_cents: spent,
                            });
                            dep_fees += pf;
                            dep_int += pi;
                            dep_prin += pp;
                            touched.push(b.bill_no);
                            bill_allocs.push(DepositBillAllocation {
                                bill_no: b.bill_no,
                                due_date: b.due_date.clone(),
                                allocated_fees_cents: pf,
                                allocated_interest_cents: pi,
                                allocated_principal_cents: pp,
                                total_cents: spent,
                                bill_remaining_after_cents: b.remaining_due_cents,
                            });
                            remaining -= spent;
                        }
                    }
                }

                let sweep_indices: Vec<usize> = if input.allocation_strategy == AllocationStrategy::EqualDistribution {
                    (0..bills.len()).filter(|&i| bills[i].remaining_due_cents > 0).collect()
                } else {
                    open_indices
                };

                for &bi in &sweep_indices {
                    if remaining <= 0 {
                        break;
                    }
                    let block_unopened_fee = bill_dates[bi].0 > *eff
                        && (fees_only(dep) || bills[..bi].iter().any(|p| p.remaining_due_cents > 0));
                    let b = &mut bills[bi];
                    if b.remaining_due_cents <= 0 {
                        continue;
                    }
                    // Issue #50 & #172: apply unapplied interest credit only to due bills (`due_date <= *eff`)
                    // directly to this bill's scheduled interest so freed cash reduces principal!
                    if amort_unapplied_int_credit > 0 && bill_dates[bi].1 <= *eff {
                        let i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                        let credit = amort_unapplied_int_credit.min(i_rem);
                        if credit > 0 {
                            b.scheduled_interest_cents -= credit;
                            b.scheduled_principal_cents =
                                checked_add_i64(b.scheduled_principal_cents, credit, "schedPrin")?;
                            amort_unapplied_int_credit -= credit;
                        }
                    }
                    let mut pf = 0i64;
                    let mut pi = 0i64;
                    let mut pp = 0i64;
                    let mut bill_inst_rem = b.remaining_due_cents;
                    for bucket in &active_buckets {
                        match bucket.as_str() {
                            "FEES" => {
                                // #145 Small #23: Never raid unopened future bills' per-term fees on FEES-only
                                // payments or while earlier bills remain unpaid.
                                if block_unopened_fee {
                                    continue;
                                }
                                let due = (b.scheduled_fees_cents - b.paid_fees_cents - pf).max(0);
                                let pay = remaining.min(due);
                                pf += pay;
                                remaining -= pay;
                                bill_inst_rem = (bill_inst_rem - pay).max(0);
                            }
                            "INTEREST" => {
                                let due = (b.scheduled_interest_cents - b.paid_interest_cents - pi).max(0);
                                let cap = if input.fees_count_toward_delinquency { due } else { due.min(bill_inst_rem) };
                                let pay = remaining.min(cap);
                                pi += pay;
                                remaining -= pay;
                                bill_inst_rem = (bill_inst_rem - pay).max(0);
                            }
                            "PRINCIPAL" => {
                                let due = (b.scheduled_principal_cents - b.paid_principal_cents - pp).max(0);
                                let cap = if input.fees_count_toward_delinquency { due } else { due.min(bill_inst_rem) };
                                let pay = remaining.min(cap);
                                pp += pay;
                                remaining -= pay;
                                bill_inst_rem = (bill_inst_rem - pay).max(0);
                            }
                            _ => unreachable!("buckets validated upfront"),
                        }
                    }

                    let spent = checked_add_i64(checked_add_i64(pf, pi, "billSpentCents")?, pp, "billSpentCents")?;
                    if spent > 0 {
                        b.paid_fees_cents = checked_add_i64(b.paid_fees_cents, pf, "paidFeesCents")?;
                        b.paid_interest_cents = checked_add_i64(b.paid_interest_cents, pi, "paidInterestCents")?;
                        b.paid_principal_cents = checked_add_i64(b.paid_principal_cents, pp, "paidPrincipalCents")?;
                        b.total_paid_cents = checked_add_i64(b.total_paid_cents, spent, "billTotalPaidCents")?;
                        b.remaining_due_cents = (b.remaining_due_cents - spent).max(0);
                        b.payments.push(BillPaymentSlice {
                            deposit_id: dep.id.clone(),
                            effective_date: eff.to_iso(),
                            allocated_fees_cents: pf,
                            allocated_interest_cents: pi,
                            allocated_principal_cents: pp,
                            total_cents: spent,
                        });
                        dep_fees = checked_add_i64(dep_fees, pf, "depositFeesCents")?;
                        dep_int = checked_add_i64(dep_int, pi, "depositInterestCents")?;
                        dep_prin = checked_add_i64(dep_prin, pp, "depositPrincipalCents")?;
                        if !touched.contains(&b.bill_no) {
                            touched.push(b.bill_no);
                        }
                        if let Some(existing) = bill_allocs.iter_mut().find(|a| a.bill_no == b.bill_no) {
                            existing.allocated_fees_cents =
                                checked_add_i64(existing.allocated_fees_cents, pf, "billAllocFeesCents")?;
                            existing.allocated_interest_cents =
                                checked_add_i64(existing.allocated_interest_cents, pi, "billAllocInterestCents")?;
                            existing.allocated_principal_cents =
                                checked_add_i64(existing.allocated_principal_cents, pp, "billAllocPrincipalCents")?;
                            existing.total_cents = checked_add_i64(existing.total_cents, spent, "billAllocTotalCents")?;
                            existing.bill_remaining_after_cents = b.remaining_due_cents;
                        } else {
                            bill_allocs.push(DepositBillAllocation {
                                bill_no: b.bill_no,
                                due_date: b.due_date.clone(),
                                allocated_fees_cents: pf,
                                allocated_interest_cents: pi,
                                allocated_principal_cents: pp,
                                total_cents: spent,
                                bill_remaining_after_cents: b.remaining_due_cents,
                            });
                        }
                    }
                }

                // Issue #48 (FTC 16 CFR § 444.4): dated fee money only fills a gap that the fee itself
                // created on due bills (or the single next bill when payment was large enough); never carried forward!
                let pushed_h = credit_dated_fee_gaps(
                    &dep.id,
                    *eff,
                    net_cash,
                    if fees_only(dep) { 0 } else { dated_fees_paid_before_bills },
                    if fees_only(dep) { 0 } else { added_interest_paid_before_bills },
                    &bill_rem_before,
                    &sweep_indices,
                    &mut bills,
                    &bill_dates,
                )?;
                if pushed_h > 0 {
                    let off_io = pushed_h.min(amort_io_overpaid_credit);
                    amort_io_overpaid_credit -= off_io;
                    amort_fee_pushed_int = checked_add_i64(
                        amort_fee_pushed_int,
                        pushed_h - off_io,
                        "amortFeePushedInt",
                    )?;
                }
            }

            // Optional excess-to-principal curtailment (#29)
            let mut dep_excess_prin = 0i64;
            if remaining > 0 && dep_excess_to_prin {
                let rem_prin_now = (running_loan_principal - dep_prin).max(0);
                dep_excess_prin = remaining.min(rem_prin_now);
                remaining -= dep_excess_prin;
                if dep_excess_prin > 0 {
                    amort_paid_ahead.borrow_mut().push((*eff, -dep_excess_prin));
                }
                dep_prin = checked_add_i64(dep_prin, dep_excess_prin, "depositPrincipalCents")?;
            }

            // Pay dated fees after if FEES was not first in custom waterfall
            if !fees_first && remaining > 0 && active_buckets.iter().any(|b| b == "FEES") {
                for df in &mut dated_fees {
                    if remaining <= 0 {
                        break;
                    }
                    if df.effective_date <= *eff && df.waived_date.is_none_or(|w| *eff < w) {
                        let fee_due = (df.amount_cents - df.paid_cents).max(0);
                        let pf = remaining.min(fee_due);
                        if pf > 0 {
                            remaining -= pf;
                            df.paid_cents = checked_add_i64(df.paid_cents, pf, "datedFeePaidCents")?;
                            df.paid_by.push(dep.id.clone());
                            dep_fees = checked_add_i64(dep_fees, pf, "depositFeesCents")?;
                        }
                    }
                }
            }

            total_paid_prin_running =
                checked_add_i64(total_paid_prin_running, dep_prin, "totalPaidPrincipalCents")?;
            set_aside_cents -= (dep_prin - running_loan_principal).clamp(0, set_aside_cents);
            running_loan_principal = (running_loan_principal - dep_prin).max(0);
            if dep_prin > 0 {
                amort_prin_timeline.push((*eff, running_loan_principal));
                let reclass_dep = refresh_io_bills(
                    &amort_prin_timeline,
                    Some(*eff),
                    true,
                    &mut bills,
                    &bill_dates,
                    &mut deferred_carried_after,
                    &mut next_bill_carried_after,
                    &mut at_end_carried_after,
                    &is_io_bill,
                    &period_anchor_days,
                )?;
                apply_io_reclass(
                    reclass_dep,
                    &mut amort_fee_pushed_int,
                    &mut amort_io_overpaid_credit,
                )?;
            }
            total_overpayment_cents =
                checked_add_i64(total_overpayment_cents, remaining, "unallocatedOverpaymentCents")?;
            deposit_traces.push(DepositAllocationTrace {
                deposit_id: dep.id.clone(),
                effective_date: eff.to_iso(),
                channel: dep.channel.clone(),
                note: dep.note.clone(),
                gross_amount_cents: dep.amount_cents,
                refunded_cents: refunded_as_of,
                net_applied_cents: net_cash - remaining,
                excess_to_principal_cents: dep_excess_prin,
                unallocated_excess_cents: remaining,
                allocated_fees_cents: dep_fees,
                allocated_interest_cents: dep_int,
                allocated_principal_cents: dep_prin,
                loan_principal_before_cents: loan_prin_before,
                loan_principal_after_cents: running_loan_principal,
                bills_touched: touched,
                bill_allocations: bill_allocs,
                refunds: active_refunds_as_of,
                active: dep.active && !returned_as_of,
                applied_as_of_snapshot: true,
                held_until_due_date: None,
            });
        }
        // #183: Emit traces for any AMORTIZED deposits still parked or future-dated past `snapshot`.
        dep_queue.sort_by_key(|q| (q.orig_eff, q.seq));
        for q in dep_queue {
            if q.dep.is_adhoc_refund {
                continue;
            }
            if q.was_held {
                let net = (q.dep.amount_cents - q.refunded_as_of).max(0);
                if net > 0 {
                    held_early_payments_cents = checked_add_i64(
                        held_early_payments_cents,
                        net,
                        "heldEarlyPaymentsCents",
                    )?;
                }
                deposit_traces.push(DepositAllocationTrace {
                    deposit_id: q.dep.id.clone(),
                    effective_date: q.orig_eff.to_iso(),
                    channel: q.dep.channel.clone(),
                    note: q.dep.note.clone(),
                    gross_amount_cents: q.dep.amount_cents,
                    refunded_cents: q.refunded_as_of,
                    net_applied_cents: 0,
                    excess_to_principal_cents: 0,
                    unallocated_excess_cents: 0,
                    allocated_fees_cents: 0,
                    allocated_interest_cents: 0,
                    allocated_principal_cents: 0,
                    loan_principal_before_cents: running_loan_principal,
                    loan_principal_after_cents: running_loan_principal,
                    bills_touched: Vec::new(),
                    bill_allocations: Vec::new(),
                    refunds: q.active_refunds_as_of,
                    active: q.dep.active && !q.returned_as_of,
                    applied_as_of_snapshot: net == 0,
                    held_until_due_date: if net > 0 { Some(q.exec_date.to_iso()) } else { None },
                });
            } else {
                let returned_as_of = deposit_returned_as_of(q.dep, snapshot, as_known_on)?;
                let mut active_refunds_as_of: Vec<ServicingRefund> = Vec::new();
                let mut refunded_as_of = 0i64;
                for r in &q.dep.refunds {
                    if !event_known_on(&r.entered_date, as_known_on)? {
                        continue;
                    }
                    if Ymd::parse(&r.effective_date).is_some_and(|d| {
                        d <= snapshot && (r.mode == RefundMode::BackdatedReversal || d <= q.orig_eff)
                    }) {
                        refunded_as_of =
                            checked_add_i64(refunded_as_of, r.amount_cents.max(0), "refundedCents")?;
                        active_refunds_as_of.push(r.clone());
                    }
                }
                deposit_traces.push(DepositAllocationTrace {
                    deposit_id: q.dep.id.clone(),
                    effective_date: q.orig_eff.to_iso(),
                    channel: q.dep.channel.clone(),
                    note: q.dep.note.clone(),
                    gross_amount_cents: q.dep.amount_cents,
                    refunded_cents: refunded_as_of,
                    net_applied_cents: 0,
                    excess_to_principal_cents: 0,
                    unallocated_excess_cents: 0,
                    allocated_fees_cents: 0,
                    allocated_interest_cents: 0,
                    allocated_principal_cents: 0,
                    loan_principal_before_cents: running_loan_principal,
                    loan_principal_after_cents: running_loan_principal,
                    bills_touched: Vec::new(),
                    bill_allocations: Vec::new(),
                    refunds: active_refunds_as_of,
                    active: q.dep.active && !returned_as_of,
                    applied_as_of_snapshot: false,
                    held_until_due_date: None,
                });
            }
        }

        // #147 & #163: Interleave remaining AMORTIZED lifecycle events and forward-dated cash
        // refunds / ad-hoc refunds on or before snapshot in exact chronological order (#96, #98, #99, #114).
        loop {
            let own_day = amort_paid_off || amort_post_near_payoff.is_some();
            let counts_on = |i: usize| {
                if own_day
                    || refund_counts_on[i] == forward_refunds[i].eff
                    || (input.early_installments == EarlyInstallmentRule::OnDueDate
                        && forward_refunds[i].linked_dep_id.as_deref().is_some_and(|lid| {
                            !deposit_traces
                                .iter()
                                .any(|t| t.deposit_id == lid && t.applied_as_of_snapshot)
                        }))
                {
                    forward_refunds[i].eff
                } else {
                    refund_counts_on[i]
                }
            };
            let next_rf = (0..forward_refunds.len())
                .filter(|&i| !processed_fwd_refund[i] && forward_refunds[i].eff <= snapshot)
                .min_by_key(|&i| (counts_on(i), i));
            let next_lc = amort_lifecycle_dates
                .get(amort_lc_idx)
                .copied()
                .filter(|&d| d <= snapshot);
            if let Some(d) = next_lc.filter(|&d| next_rf.is_none_or(|ri| d < counts_on(ri))) {
                amort_lc_idx += 1;
                run_amort_lifecycle_day!(d, true);
            } else if let Some(ri) = next_rf {
                processed_fwd_refund[ri] = true;

                let rf_ev = &forward_refunds[ri];
                let ref_d = counts_on(ri);
                let was_paid_off = amort_paid_off
                    || (running_loan_principal == 0 && set_aside_cents == 0 && amort_post_near_payoff.is_some_and(|(_, p, i)| p == 0 && i <= 0));
                let nsc_rf = non_slice_credits_for(&bills);
                sync_bill_payment_slices_to_totals(&mut bills, &mut deposit_traces, &nsc_rf);
                let rf_out = apply_cash_refund_event(
                    input,
                    rf_ev.eff,
                    &rf_ev.refund,
                    rf_ev.linked_dep_id.as_deref(),
                    rf_ev.adhoc_dep,
                    was_paid_off,
                    running_loan_principal,
                    &mut total_refunded_cents,
                    &mut total_overpayment_cents,
                    &mut deposit_traces,
                    &mut bills,
                    &bill_dates,
                    &mut bill_reopen_due_floor,
                    &mut dated_fees,
                    &mut bill_gap_credits.borrow_mut(),
                )?;
                let (rev_prin, rev_int) = (rf_out.rev_prin, rf_out.rev_int);
                let unbilled_rev_int = (rev_int - rf_out.rev_cash_bill_int - rf_out.rev_io_reclass_int).max(0);
                if rf_out.rev_io_reclass_int > 0 {
                    let off_io = rf_out.rev_io_reclass_int.min(amort_io_overpaid_credit);
                    amort_io_overpaid_credit -= off_io;
                    let rem_io_rev = rf_out.rev_io_reclass_int - off_io;
                    if rem_io_rev > 0 {
                        amort_opening_int_remaining = checked_add_i64(
                            amort_opening_int_remaining,
                            rem_io_rev,
                            "amortRefundIoReclassInt",
                        )?;
                    }
                }
                if rf_out.rev_gap_pushed_int > 0 {
                    amort_fee_pushed_int = (amort_fee_pushed_int - rf_out.rev_gap_pushed_int).max(0);
                }
                if rev_prin > 0 || rev_int > 0 {
                    let po_prev = amort_settled_on.or(paid_off_date);
                    if was_paid_off && settled_on_any.is_none() {
                        settled_on_any = po_prev.or(Some(ref_d));
                    }
                    if was_paid_off {
                        reopened_on_any = Some(reopened_on_any.map_or(ref_d, |e| e.max(ref_d)));
                        amort_paid_off = false;
                        paid_off_date = None;
                    }
                    running_loan_principal = checked_add_i64(running_loan_principal, rev_prin, "amortRefundPrin")?;
                    total_paid_prin_running = (total_paid_prin_running - rev_prin).max(0);
                    if rev_prin > 0 {
                        amort_prin_timeline.push((ref_d, running_loan_principal));
                        if was_paid_off {
                            principal_moves.borrow_mut().push((ref_d, rev_prin));
                        } else {
                            let absorbed = move_refunded_principal(
                                ref_d,
                                rf_out.rev_prin_on_top,
                                &mut amort_paid_ahead.borrow_mut(),
                                &mut amort_refund_moves.borrow_mut(),
                            );
                            if absorbed > 0
                                && live_recalc_occurred
                                && !amort_paid_off
                                && amort_post_near_payoff.is_none()
                                && bill_dates.iter().any(|&(_, d)| d > ref_d)
                            {
                                apply_one_recalc_batch(
                                    LiveRecalcBatch {
                                        ev_date: ref_d,
                                        recalc_payment: false,
                                        first_due_override: None,
                                        scra_reduction: None,
                                    },
                                    live_recalc_idx,
                                    true,
                                    &mut live_recalc_occurred,
                                    &mut active_regular_pmt,
                                    LiveRecalcContext {
                                        real_principal: running_loan_principal,
                                        interest_to: None,
                                        bal_mods_applied: am_mod_idx,
                                        cur_set_aside: set_aside_cents,
                                        future_unpaid_dated_fees: 0,
                                        future_opening_int: 0,
                                        future_int_credit: 0,
                                        dsi_carry: None,
                                    },
                                    &mut bills,
                                    &bill_dates,
                                    &mut deferred_carried_after,
                                    &mut next_bill_carried_after,
                                    &mut at_end_carried_after,
                                    &period_anchor_days,
                                    &is_io_bill,
                                )?;
                            }
                            let reclass_rf = refresh_io_bills(
                                &amort_prin_timeline,
                                Some(ref_d),
                                true,
                                &mut bills,
                                &bill_dates,
                                &mut deferred_carried_after,
                                &mut next_bill_carried_after,
                                &mut at_end_carried_after,
                                &is_io_bill,
                                &period_anchor_days,
                            )?;
                            apply_io_reclass(
                                reclass_rf,
                                &mut amort_fee_pushed_int,
                                &mut amort_io_overpaid_credit,
                            )?;
                        }
                    }
                    if let Some((np_d, np_p, np_i)) = amort_post_near_payoff {
                        let acc = if ref_d > np_d && np_p > 0 {
                            accrue_across_rates_and_anchors(
                                np_p, np_d, ref_d, effective_base_rate_m, &rate_overrides_m,
                                input.convention, input.rounding_mode, effective_anchor_opt,
                                &anchor_schedule.borrow(), ppy_u32, None, None,
                            )?.0
                        } else {
                            0
                        };
                        amort_post_near_payoff = Some((
                            ref_d.max(np_d),
                            checked_add_i64(np_p, rev_prin, "amortRefundNpPrin")?,
                            checked_add_i64(checked_add_i64(np_i, acc, "amortRefundNpInt")?, rev_int, "amortRefundNpInt")?,
                        ));
                    } else if unbilled_rev_int > 0 {
                        amort_opening_int_remaining = checked_add_i64(amort_opening_int_remaining, unbilled_rev_int, "amortRefundOpenInt")?;
                    }
                    if was_paid_off {
                        rebuild_reopened_bills_after_payoff(
                            po_prev.unwrap_or(ref_d), ref_d, rev_prin, rev_int, false,
                            paid_ahead_for_refund(rf_ev.linked_dep_id.as_deref()), active_regular_pmt,
                            input.billing_model, input.convention, input.rounding_mode,
                            use_anchor_for_conv, effective_first_anchor,
                            effective_base_rate_m, &rate_overrides_m, &anchor_schedule.borrow(),
                            &period_anchor_days, &period_freqs_cell.borrow(), &period_sm_pairs_cell.borrow(), active_freq_cell.get(),
                            active_sm_pair, false, &mut bills, &bill_dates,
                            &mut deposit_traces, &mut bill_reopen_due_floor, &rate_timeline,
                        )?;
                    }
                }
            } else {
                break;
            }
        }

        // Apply any remaining balance mods up to snapshot
        let mut earliest_end_bm: Option<Ymd> = None;
        while am_mod_idx < bal_mods_as_of_snapshot.len() {
            let (md, amt) = bal_mods_as_of_snapshot[am_mod_idx];
            am_mod_idx += 1;
            running_loan_principal = checked_add_i64(running_loan_principal, amt, "runningLoanPrincipalCents")?.max(0);
            amort_prin_timeline.push((md, running_loan_principal));
            earliest_end_bm = Some(earliest_end_bm.map_or(md, |e| e.min(md)));
            apply_bal_mod_to_amort_np(md, amt, &mut amort_post_near_payoff, &mut accrual_lines)?;
            if amt > 0 && running_loan_principal > 0 {
                let was_po = amort_paid_off || amort_settled_on.is_some() && running_loan_principal == amt;
                let po_prev = amort_settled_on.or(paid_off_date);
                amort_paid_off = false;
                paid_off_date = None;
                if was_po {
                    if let Some(sd) = po_prev {
                        settled_on_any = settled_on_any.or(Some(sd));
                        reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                        rebuild_reopened_bills_after_payoff(
                            sd, md, amt, 0, true, false, active_regular_pmt,
                            input.billing_model, input.convention, input.rounding_mode,
                            use_anchor_for_conv, effective_first_anchor,
                            effective_base_rate_m, &rate_overrides_m, &anchor_schedule.borrow(),
                            &period_anchor_days, &period_freqs_cell.borrow(), &period_sm_pairs_cell.borrow(), active_freq_cell.get(),
                            active_sm_pair, false, &mut bills, &bill_dates,
                            &mut deposit_traces, &mut bill_reopen_due_floor, &rate_timeline,
                        )?;
                    }
                }
            }
        }
        if let Some(cd) = earliest_end_bm {
            let reclass_end = refresh_io_bills(
                &amort_prin_timeline,
                Some(cd),
                true,
                &mut bills,
                &bill_dates,
                &mut deferred_carried_after,
                &mut next_bill_carried_after,
                &mut at_end_carried_after,
                &is_io_bill,
                &period_anchor_days,
            )?;
            apply_io_reclass(
                reclass_end,
                &mut amort_fee_pushed_int,
                &mut amort_io_overpaid_credit,
            )?;
        }
        // Apply any remaining future live_recalc batches already agreed (e.g. temporary rate `until > snapshot`, #105/#106).
        let amort_unpaid_dated_fees_snap: i64 = if default_waterfall.first().is_some_and(|b| b == "FEES")
            && !input.fees_count_toward_delinquency
        {
            dated_fees
                .iter()
                .filter(|df| {
                    df.effective_date <= snapshot
                        && df.waived_date.is_none_or(|w| snapshot < w)
                })
                .map(|df| (df.amount_cents - df.paid_cents).max(0))
                .sum()
        } else {
            0
        };
        take_advance_payment(snapshot, &mut active_regular_pmt);
        closing_regular_pmt = active_regular_pmt;
        if !amort_paid_off && amort_post_near_payoff.is_none() {
            let paid_before_lr3 = if input.billing_model == BillingModel::Amortized
                && live_recalc_idx < live_recalc_batches.len()
                && bills.iter().zip(bill_dates.iter()).any(|(b, &(_, bd))| bd > snapshot && b.total_paid_cents > 0)
                && (set_aside_events.iter().any(|e| e.eff <= snapshot)
                    || add_to_principal_events.iter().any(|e| e.eff <= snapshot)
                    || forgive_events.iter().any(|e| e.0 <= snapshot && e.2 > 0)
                    || bal_mods_as_of_snapshot.iter().any(|&(md, a)| md <= snapshot && a < 0)
                    || !amort_paid_ahead.borrow().is_empty())
            {
                Some(
                    bills
                        .iter()
                        .map(|b| (b.scheduled_interest_cents, b.scheduled_principal_cents, b.paid_interest_cents, b.paid_principal_cents, b.paid_fees_cents))
                        .collect::<Vec<_>>(),
                )
            } else {
                None
            };
            apply_live_recalc_up_to(
                last_bill_date,
                false,
                &mut live_recalc_idx,
                &mut live_recalc_occurred,
                &mut active_regular_pmt,
                LiveRecalcContext {
                    real_principal: running_loan_principal,
                    interest_to: None,
                    bal_mods_applied: am_mod_idx,
                    cur_set_aside: set_aside_cents,
                    future_unpaid_dated_fees: amort_unpaid_dated_fees_snap,
                    future_opening_int: amort_opening_int_remaining.max(0),
                    future_int_credit: amort_unapplied_int_credit.max(0),
                    dsi_carry: None,
                },
                &mut bills,
                &bill_dates,
                &mut deferred_carried_after,
                &mut next_bill_carried_after,
                &mut at_end_carried_after,
                &period_anchor_days,
                &is_io_bill,
            )?;
            if let Some(before) = paid_before_lr3 {
                let principal_before_interest = input.allocation_strategy == AllocationStrategy::CustomOrder
                    && default_waterfall.iter().position(|b| b == "PRINCIPAL")
                        < default_waterfall.iter().position(|b| b == "INTEREST");
                let (net_dp, unnamed_dp) = reconcile_amort_paid_ahead_after_prin_move(
                    snapshot,
                    &before,
                    input.fees_count_toward_delinquency,
                    principal_before_interest,
                    &mut bills,
                    &bill_dates,
                    &mut deposit_traces,
                    &mut total_overpayment_cents,
                )?;
                amort_opening_prin_reclass = checked_add_i64(
                    amort_opening_prin_reclass,
                    unnamed_dp,
                    "amortOpeningPrinReclass",
                )?;
                if net_dp != 0 {
                    running_loan_principal = (running_loan_principal - net_dp).max(0);
                    amort_prin_timeline.push((snapshot, running_loan_principal));
                }
            }
        }
        if let Some(hook) = late_fee_hook {
            flush_late_fee_cutoffs(
                None,
                hook,
                &bills,
                &bill_dates,
                running_loan_principal,
                &mut dated_fees,
                true,
            )?;
        }
        // Issue #135: Reopen a settled AMORTIZED loan when a later dated fee, interest adjustment, or advance is owed as of snapshot.
        let snap_unpaid_fees_amort = sum_unpaid_fees_at(snapshot, &bills, &bill_dates, &dated_fees)?;
        if amort_paid_off
            && (snap_unpaid_fees_amort > 0
                || amort_post_near_payoff.is_some_and(|(_, p, i)| p > 0 || i > 0))
        {
            amort_paid_off = false;
            paid_off_date = None;
        }
        if !amort_paid_off {
            if let Some(settled_on) = amort_settled_on {
                let last_bill_idx = bills.len().saturating_sub(1);
                let past_maturity = bill_dates.last().is_some_and(|&(_, ld)| ld < snapshot);
                for (bi, (b, &(_, due_y))) in bills.iter_mut().zip(bill_dates.iter()).enumerate() {
                    let is_last_post_mat = past_maturity && bi == last_bill_idx;
                    let collapse_settled = due_y <= settled_on && b.remaining_due_cents == 0 && b.total_paid_cents < b.total_due_cents;
                    // #145 Small #16: Only collapse interim bills strictly on or before the reopening date so a reopened
                    // advance/refund billed on the next scheduled bill turns PAST_DUE on time instead of rolling forever!
                    let collapse_interim = if let Some(rd) = reopened_on_any {
                        !is_last_post_mat
                            && due_y <= rd
                            && due_y < snapshot
                            && b.remaining_due_cents > 0
                    } else {
                        !is_last_post_mat
                            && due_y < snapshot
                            && b.remaining_due_cents > 0
                    };
                    if collapse_settled || collapse_interim {
                        b.scheduled_interest_cents = b.paid_interest_cents;
                        b.scheduled_principal_cents = b.paid_principal_cents;
                        b.scheduled_fees_cents = b.paid_fees_cents;
                        b.total_due_cents = b.total_paid_cents;
                        b.remaining_due_cents = 0;
                        b.days_past_due = 0;
                        b.status = "PAID".into();
                        if b.total_paid_cents == 0 {
                            b.opening_balance_cents = 0;
                            b.closing_balance_cents = 0;
                        }
                    }
                }
            }
        }
        amort_unapplied_int_credit_final = amort_unapplied_int_credit;
        amort_fee_pushed_int_final = amort_fee_pushed_int;
        amort_io_overpaid_credit_final = amort_io_overpaid_credit;
        amort_prin_timeline_final = amort_prin_timeline;
        amort_post_near_payoff_final = amort_post_near_payoff;
        if let Some((_, _, np_i)) = amort_post_near_payoff {
            closing_at_end_int = amort_np_waiting.min(np_i.max(0));
        }
    }

    // Unwrap post-loop RefCell/Cell state once now that all three model loops are complete.
    warnings.extend(agreement_warnings_cell.borrow_mut().drain(..));
    let active_freq_final = active_freq_cell.get();
    let opening_charged_through_final = opening_charged_through_cell.get();
    let period_freqs_final = period_freqs_cell.into_inner();
    let period_sm_pairs_final = period_sm_pairs_cell.into_inner();
    let anchor_schedule_final = anchor_schedule.into_inner();
    let overridden_bill_dates_final = overridden_bill_dates.into_inner();
    let skipped_set_final = skipped_set.into_inner();
    let skip_interest_rule_by_period_final = skip_interest_rule_by_period.into_inner();
    let waived_skip_intervals_final = waived_skip_intervals.into_inner();
    let at_end_skip_intervals_final = at_end_skip_intervals.into_inner();
    let bill_period_accrued_by_due_final = bill_period_accrued_by_due.into_inner();
    let mob_forced_by_days_final = mob_forced_by_days.into_inner();
    let principal_moves_final = principal_moves.into_inner();
    let amort_refund_moves_final = amort_refund_moves.into_inner();
    let opening_prepaid_periods_final = opening_prepaid_periods.into_inner();
    let late_fee_credits_final = late_fee_credits.into_inner();

    let ctx = PostLoopContext {
        input,
        skip_projection,
        start,
        schedule_start,
        snapshot,
        ppy_u32,
        initial_balance,
        initial_pmt,
        active_regular_pmt,
        closing_regular_pmt,
        balloon_cents,
        effective_base_rate_m,
        rate_timeline: &rate_timeline,
        rate_overrides_m: &rate_overrides_m,
        accrual_suspended_as_of_snapshot,
        cancel_date_as_of,
        active_freq: active_freq_final,
        active_sm_pair,
        active_io_periods,
        onboarding_unpaid_count,
        effective_first_anchor,
        effective_anchor_opt,
        post_last_bill_anchor,
        use_anchor_for_conv,
        opening_parsed: &opening_parsed,
        opening_split_opt,
        opening_stub_opt,
        opening_next_bill_int,
        opening_at_end_int,
        opening_deferred_int,
        opening_charged_through: opening_charged_through_final,
        opening_prepaid_periods: &opening_prepaid_periods_final,
        parsed_changes: &parsed_changes,
        parsed_int_adjs: &parsed_int_adjs,
        agreement_days: &agreement_days,
        active_due_dates: &active_due_dates,
        period_anchor_days: &period_anchor_days,
        period_freqs: &period_freqs_final,
        period_sm_pairs: &period_sm_pairs_final,
        anchor_schedule: &anchor_schedule_final,
        overridden_bill_dates: &overridden_bill_dates_final,
        skipped_set: &skipped_set_final,
        skip_interest_rule_by_period: &skip_interest_rule_by_period_final,
        waived_skip_intervals: &waived_skip_intervals_final,
        at_end_skip_intervals: &at_end_skip_intervals_final,
        is_io_bill: &is_io_bill,
        next_bill_carried_after: &next_bill_carried_after,
        deferred_carried_after: &deferred_carried_after,
        at_end_carried_after: &at_end_carried_after,
        bill_dates: &bill_dates,
        bill_reopen_due_floor: &bill_reopen_due_floor,
        bill_period_accrued_by_due: &bill_period_accrued_by_due_final,
        mob_forced_by_days: &mob_forced_by_days_final,
        bal_mods: &bal_mods,
        bal_mods_as_of_snapshot: &bal_mods_as_of_snapshot,
        principal_moves: &principal_moves_final,
        amort_refund_moves: &amort_refund_moves_final,
        dated_fees: &dated_fees,
        late_fee_credits: &late_fee_credits_final,
        default_waterfall: &default_waterfall,
        modifications_records: &modifications_records,
        live_recalc_occurred,
        reopened_on_any,
        applied_due_date_changes,
        applied_term_changes,
        applied_rate_changes,
        applied_payment_changes,
        total_capitalized_principal_cents,
        total_set_aside_from_principal_cents,
        total_forgiven_cents,
        total_refunded_cents,
        total_interest_adjustments_cents,
        settled_origination_fee_rebate_cents,
        closing_at_end_int,
        closing_next_bill_paid_int,
    };
    let mut dsi_closing = DsiClosingState {
        dsi_principal,
        dsi_unpaid_interest,
        dsi_closing_unpaid_interest,
        dsi_neg_int_adj_credits,
        dsi_closing_carry,
        dsi_closing_stretch_origin,
        dsi_wbp_closing_state,
    };
    let mob_closing = MobClosingState {
        mob_closing_last_assessed,
        mob_closing_billed_unpaid_interest,
        mob_closing_open_billed_prin,
        mob_closing_stub_interest,
        mob_closing_split,
        mob_closing_split_wps,
    };
    let mut amort_closing = AmortClosingState {
        amort_paid_off,
        amort_settled_on,
        amort_forgiven_prin,
        amort_int_credit_to_prin,
        amort_opening_int_remaining,
        amort_closing_split,
        amort_closing_stub_earned,
        amort_unapplied_int_credit_final,
        amort_fee_pushed_int_final,
        amort_io_overpaid_credit_final,
        amort_opening_prin_reclass,
        amort_prin_timeline_final,
        amort_post_near_payoff_final,
    };

    let (mut cls, closing_snapshot, (highlights, summary)) = {
        let mut pl_mut = PostLoopMut {
            bills: &mut bills,
            deposit_traces: &mut deposit_traces,
            accrual_lines: &mut accrual_lines,
            warnings: &mut warnings,
            paid_off_date: &mut paid_off_date,
            set_aside_cents: &mut set_aside_cents,
            held_early_payments_cents: &mut held_early_payments_cents,
            total_overpayment_cents: &mut total_overpayment_cents,
            unused_interest_credit_cents: &mut unused_interest_credit_cents,
            closing_next_bill_int: &mut closing_next_bill_int,
            closing_at_end_int_for_snap: &mut closing_at_end_int_for_snap,
        };
        let mut cls = classify_bills_and_payoff(&ctx, &mut pl_mut, &dsi_closing, &mut amort_closing, payoff_out)?;
        let closing_snapshot = build_closing_handoff(&ctx, &mut pl_mut, &mut dsi_closing, &mob_closing, &amort_closing, &cls)?;
        let hs = build_forecast_and_summary(&ctx, &mut pl_mut, &dsi_closing, &mob_closing, &amort_closing, &mut cls)?;
        (cls, closing_snapshot, hs)
    };

    if input.late_fee_rule.is_some() {
        return evaluate_contract_late_fees(LateFeeEvalArgs {
            input,
            snapshot,
            as_known_on,
            base_rate_m,
            skip_projection,
            rate_timeline: &rate_timeline,
            bill_dates: &bill_dates,
            skipped_set: &skipped_set_final,
            highlights,
            summary,
            tila,
            bills,
            deposit_traces,
            fee_ledger: cls.fee_ledger,
            interest_adjustment_records,
            accrual_lines,
            closing_snapshot,
            warnings,
            modifications_records,
            bill_gap_credits: &bill_gap_credits.borrow(),
            amort_closing_deposits: &amort_closing_deposits,
        });
    }

    let nsc_final = non_slice_credits_for(&bills);
    if input.billing_model == BillingModel::Amortized {
        put_closing_payments_on_bills(&mut bills, &mut deposit_traces, &amort_closing_deposits);
        sync_bill_payment_slices_to_totals(&mut bills, &mut deposit_traces, &nsc_final);
    } else {
        sync_bill_payment_slices_to_totals(&mut bills, &mut deposit_traces, &nsc_final);
        split_bill_lines_like_payments(&mut bills, &mut deposit_traces);
    }

    let markdown_explanation = build_markdown_explanation(input, base_rate_m, &tila, &summary, &highlights);
    let fee_ledger = std::mem::take(&mut cls.fee_ledger);

    Ok(ServicingEvaluationReport {
        core_version: env!("CARGO_PKG_VERSION").to_string(),
        loan_id: input.id.clone(),
        loan_name: input.name.clone(),
        snapshot_date: input.snapshot_date.clone(),
        highlights,
        summary,
        tila: if wants_section(ServicingReportSection::Tila) { tila } else { TilaDisclosure::default() },
        bills: if wants_section(ServicingReportSection::Bills) { bills } else { Vec::new() },
        deposit_traces: if wants_section(ServicingReportSection::DepositTraces) { deposit_traces } else { Vec::new() },
        fee_ledger: if wants_section(ServicingReportSection::FeeLedger) { fee_ledger } else { Vec::new() },
        interest_adjustments: if wants_section(ServicingReportSection::InterestAdjustments) { interest_adjustment_records } else { Vec::new() },
        accrual_lines: if wants_section(ServicingReportSection::AccrualLines) { accrual_lines } else { Vec::new() },
        closing_snapshot: if wants_section(ServicingReportSection::ClosingSnapshot) { closing_snapshot } else { ServicingOpeningState::default() },
        markdown_explanation,
        warnings: if wants_section(ServicingReportSection::Warnings) { warnings } else { Vec::new() },
        late_fees: Vec::new(),
        modifications: if wants_section(ServicingReportSection::Modifications) { modifications_records } else { Vec::new() },
        amounts_asked: Vec::new(),
        included_sections: input.include.clone(),
    })
}
