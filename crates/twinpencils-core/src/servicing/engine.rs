use super::engine_amort::run_amort_engine;
use super::engine_dsi::run_dsi_engine;
use super::engine_mob::run_mob_engine;
use super::handoff::build_closing_handoff;
use super::helpers::*;
use super::late_fees::*;
use super::post_loop::*;
use super::refunds_and_reopen::*;
use super::projection::{build_forecast_and_summary, classify_bills_and_payoff};
use super::setup::{prepare_loan, LoanSetup, RunState};
use super::types::*;
use crate::checked_add_i64;
use crate::date::Ymd;
use crate::tila::TilaDisclosure;

pub fn evaluate_servicing_loan(input: &ServicingLoanInput) -> Result<ServicingEvaluationReport, String> {
    if !input.certify {
        return evaluate_servicing_loan_uncertified(input);
    }
    let orig_include = input.include.clone();
    let mut full_input = input.clone();
    full_input.include = None;
    full_input.certify = false;
    let mut report = evaluate_servicing_loan_uncertified(&full_input)?;
    let cert = crate::formal_proofs::verify_servicing_report_invariants(&full_input, &report)?;
    report.certificate = Some(cert);
    report.included_sections = orig_include;
    Ok(report)
}

pub(crate) fn evaluate_servicing_loan_uncertified(
    input: &ServicingLoanInput,
) -> Result<ServicingEvaluationReport, String> {
    if let Some(op) = input.opening.as_ref() {
        if op.pending_changes.len() > 500 {
            return Err("opening.pendingChanges exceeds maximum supported length of 500".into());
        }
    }
    let pre_op_warnings = pre_opening_warnings(input);
    let merged = with_pending_changes(input);
    let input: &ServicingLoanInput = &merged;
    validate_amounts_asked(input)?;
    let mut report = evaluate_servicing_loan_inner(input, false, None, None, None, &[])?;
    let to_come = payments_to_come(input, &report)?;
    if !to_come.is_empty() {
        report = evaluate_servicing_loan_inner(input, false, None, None, None, &to_come)?;
    }
    if !pre_op_warnings.is_empty() {
        report.warnings.extend(pre_op_warnings);
    }
    let wants_asked = input
        .include
        .as_ref()
        .is_none_or(|list| list.contains(&ServicingReportSection::AmountsAsked));
    if wants_asked && !input.amounts_asked.is_empty() {
        report.amounts_asked = check_amounts_asked(input)?;
    }
    Ok(report)
}

/// Warn when caller-supplied events are dated on or before `opening.asOf` (#335 item 1).
/// Runs on the unmerged caller input so `opening.pendingChanges` and `opening.heldPayments` never trigger false warnings.
fn pre_opening_warnings(input: &ServicingLoanInput) -> Vec<ServicingWarning> {
    let Some(op_as_of) = input.opening.as_ref().and_then(|op| Ymd::parse(&op.as_of)) else {
        return Vec::new();
    };
    let as_known_on = input.as_known_on_date.as_deref().and_then(Ymd::parse);
    let mut out = Vec::new();
    let mut push_w = |kind: &str, id: &str, date_str: &str, entered: &Option<String>| {
        if !event_known_on(entered, as_known_on).unwrap_or(false) {
            return;
        }
        if let Some(d) = Ymd::parse(date_str) {
            if d <= op_as_of {
                out.push(ServicingWarning {
                    code: "EVENT_ON_OR_BEFORE_OPENING".into(),
                    id: (!id.is_empty()).then(|| id.to_string()),
                    date: Some(d.to_iso()),
                    message: format!(
                        "{kind} '{id}' effectiveDate {d} is on or before opening.asOf ({op_as_of}); events already reflected in opening are counted again if left in the input."
                    ),
                });
            }
        }
    };
    for dep in &input.deposits {
        if dep.active {
            push_w("Deposit", &dep.id, &dep.effective_date, &dep.entered_date);
        }
    }
    for fee in &input.fees {
        push_w("Fee", &fee.id, &fee.effective_date, &fee.entered_date);
    }
    for adj in &input.interest_adjustments {
        push_w("Interest adjustment", &adj.id, &adj.effective_date, &adj.entered_date);
    }
    for bm in &input.balance_modifications {
        push_w("Balance modification", &bm.id, &bm.effective_date, &bm.entered_date);
    }
    for ch in &input.changes {
        push_w("Change", ch.id(), ch.effective_date(), ch.entered_date());
    }
    out
}

pub(crate) fn evaluate_servicing_loan_with_opts(
    input: &ServicingLoanInput,
    skip_projection: bool,
) -> Result<ServicingEvaluationReport, String> {
    evaluate_servicing_loan_inner(input, skip_projection, None, None, None, &[])
}

/// Evaluate without invoking `with_skipped_month_paid_back` so the `SKIP_ALREADY_PAID`
/// probe inside `with_skipped_month_paid_back` cannot recurse (#378).
pub(super) fn evaluate_servicing_loan_no_skip_paid_back(
    input: &ServicingLoanInput,
) -> Result<ServicingEvaluationReport, String> {
    evaluate_servicing_loan_core(input, true, None, None, None, &[], true)
}

pub(crate) fn evaluate_servicing_loan_post_snapshot_replay(
    input: &ServicingLoanInput,
    post_snapshot_dep_start: Option<usize>,
) -> Result<ServicingEvaluationReport, String> {
    evaluate_servicing_loan_inner(input, false, None, None, post_snapshot_dep_start, &[])
}

/// The loan as known on `day`: without what is dated or entered later. A later `RATE` stays, for it is in the bills already (#363).
pub(crate) fn as_known_on_day(input: &ServicingLoanInput, day: Ymd) -> ServicingLoanInput {
    let cutoff = input
        .as_known_on_date
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .and_then(Ymd::parse);
    let is_known = |ed: &Option<String>| -> bool {
        match (cutoff, ed.as_deref().filter(|s| !s.trim().is_empty())) {
            (Some(c), Some(s)) => Ymd::parse(s).is_none_or(|d| d <= c),
            _ => true,
        }
    };
    let mut then = input.clone();
    then.as_known_on_date = None;
    then.amounts_asked.clear();
    then.certify = false;
    then.deposits.retain(|dep| {
        dep.active
            && is_known(&dep.entered_date)
            && Ymd::parse(&dep.effective_date).is_some_and(|d| d <= day)
    });
    for dep in &mut then.deposits {
        if dep.returned_date.as_deref().is_some_and(|rs| {
            Ymd::parse(rs).is_some_and(|rd| rd > day)
                || !is_known(&dep.return_entered_date)
        }) {
            dep.returned_date = None;
        }
        dep.refunds.retain(|rf| {
            is_known(&rf.entered_date)
                && Ymd::parse(&rf.effective_date).is_some_and(|d| d <= day)
        });
    }
    then.fees.retain(|f| {
        is_known(&f.entered_date)
            && Ymd::parse(&f.effective_date).is_some_and(|d| d <= day)
    });
    for f in &mut then.fees {
        if f.waived_date.as_deref().is_some_and(|ws| {
            Ymd::parse(ws).is_some_and(|wd| wd > day)
                || !is_known(&f.waive_entered_date)
        }) {
            f.waived_date = None;
        }
    }
    then.interest_adjustments.retain(|a| {
        is_known(&a.entered_date)
            && Ymd::parse(&a.effective_date).is_some_and(|d| d <= day)
    });
    then.balance_modifications.retain(|bm| {
        is_known(&bm.entered_date)
            && Ymd::parse(&bm.effective_date).is_some_and(|d| d <= day)
    });
    then.rate_overrides.retain(|ro| is_known(&ro.entered_date));
    then.changes.retain(|c| match c {
        ServicingChange::Rate { entered_date, .. }
        | ServicingChange::AccrualSuspend { entered_date, .. }
        | ServicingChange::AccrualResume { entered_date, .. } => is_known(entered_date),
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
            is_known(entered_date) && Ymd::parse(effective_date).is_some_and(|d| d <= day)
        }
    });
    then
}

/// Daily and monthly interest: a payment that is worked out after `snapshotDate` (a planned rate, the end of a temporary rate or
/// of the interest-only months) starts from what is owed on that day, and that follows from the days the borrower paid. So pay
/// the bills until then as listed, bills already due on `snapshotDate`, and take the payment the loan arrives at (#363).
/// `AMORTIZED` doesn't need it: its balance follows the schedule.
fn payments_to_come(
    input: &ServicingLoanInput,
    report: &ServicingEvaluationReport,
) -> Result<Vec<(Ymd, i64)>, String> {
    let Some(look) = Ymd::parse(&input.snapshot_date) else {
        return Ok(Vec::new());
    };
    let mut days: Vec<Ymd> = report
        .new_payments
        .iter()
        .map(|&(d, _)| d)
        .filter(|&d| d > look)
        .collect();
    days.sort_unstable();
    days.dedup();
    if days.is_empty()
        || input.billing_model == BillingModel::Amortized
        || report.highlights.is_paid_in_full
        || report.highlights.is_canceled
    {
        return Ok(Vec::new());
    }
    let mut ahead = as_known_on_day(input, look);
    ahead.include = None;
    ahead.small_balance_cents = 0;
    let mut bills = if wants_report_section(input, ServicingReportSection::Bills) {
        report.bills.clone()
    } else {
        evaluate_servicing_loan_inner(&ahead, false, None, None, None, &[])?.bills
    };
    let synthetic_start = ahead.deposits.len();
    let agreed_today = ahead.changes.iter().any(|c| {
        matches!(
            c,
            ServicingChange::Modify { effective_date, .. }
                | ServicingChange::Frequency { effective_date, .. }
                if Ymd::parse(effective_date) == Some(look)
        )
    });
    let mut held = report.summary.held_early_payments_cents;
    let mut from = look;
    let mut to_come = Vec::with_capacity(days.len());
    for day in days {
        let mut by_day: std::collections::BTreeMap<Ymd, i64> = std::collections::BTreeMap::new();
        let mut added_due_on_look = false;
        for b in bills.iter().filter(|b| b.remaining_due_cents > 0) {
            let Some(due) = Ymd::parse(&b.due_date).filter(|&d| d <= day) else {
                continue;
            };
            if due <= look {
                added_due_on_look = true;
            }
            let by_held = held.min(b.remaining_due_cents);
            held -= by_held;
            let pay = b.remaining_due_cents - by_held;
            if pay > 0 {
                let e = by_day.entry(due.max(from)).or_insert(0);
                *e = e.saturating_add(pay);
            }
        }
        for (d, amount_cents) in by_day {
            ahead.deposits.push(ServicingDeposit {
                id: format!("__AS_LISTED_{}", d.to_iso()),
                effective_date: d.to_iso(),
                amount_cents,
                active: true,
                ..Default::default()
            });
        }
        ahead.snapshot_date = day.to_iso();
        let post_snap = (agreed_today && added_due_on_look).then_some(synthetic_start);
        let then = evaluate_servicing_loan_inner(&ahead, false, None, None, post_snap, &[])?;
        let Some(&(_, amount)) = then.new_payments.iter().rev().find(|&&(d, _)| d == day) else {
            break;
        };
        to_come.push((day, amount));
        bills = then.bills;
        held = then.summary.held_early_payments_cents;
        from = day;
    }
    Ok(to_come)
}

/// The loan as it was handed over: without the changes, rate overrides, and balance modifications
/// after `opening.asOf`. Only for an `AMORTIZED` loan with money paid ahead; `None` when nothing has changed since.
fn as_handed_over(input: &ServicingLoanInput) -> Option<ServicingLoanInput> {
    let op = input.opening.as_ref()?;
    let as_of = Ymd::parse(&op.as_of)?;
    let since = |day: &str| Ymd::parse(day).is_some_and(|d| d > as_of);
    if input.billing_model != BillingModel::Amortized
        || (op.paid_ahead_cents <= 0 && op.prepaid_future_periods.is_empty())
        || !(input.changes.iter().any(|c| since(c.effective_date()))
            || input.rate_overrides.iter().any(|ro| since(&ro.effective_date))
            || input.balance_modifications.iter().any(|m| since(&m.effective_date)))
    {
        return None;
    }
    let mut handed_over = input.clone();
    handed_over.snapshot_date = op.as_of.clone();
    handed_over.changes.retain(|c| !since(c.effective_date()));
    handed_over.rate_overrides.retain(|ro| !since(&ro.effective_date));
    handed_over.balance_modifications.retain(|m| !since(&m.effective_date));
    handed_over.deposits.clear();
    Some(handed_over)
}

/// How much of `opening.paidAheadCents` pays principal on the bills of this input.
#[inline(never)]
fn principal_paid_ahead(input: &ServicingLoanInput) -> Result<i64, String> {
    let (setup, _, run) = prepare_loan(input, true, None, None)?;
    Ok(run
        .bills
        .iter()
        .skip(setup.onboarding_unpaid_count)
        .map(|b| b.paid_principal_cents)
        .fold(0i64, i64::saturating_add))
}

pub(super) fn evaluate_servicing_loan_inner(
    input: &ServicingLoanInput,
    skip_projection: bool,
    payoff_out: Option<(Ymd, &mut Option<Vec<PayoffScheduleDay>>)>,
    late_fee_hook: Option<&mut LateFeeCutoffHook<'_>>,
    post_snapshot_dep_start: Option<usize>,
    payments_to_come: &[(Ymd, i64)],
) -> Result<ServicingEvaluationReport, String> {
    evaluate_servicing_loan_core(
        input,
        skip_projection,
        payoff_out,
        late_fee_hook,
        post_snapshot_dep_start,
        payments_to_come,
        false,
    )
}

fn evaluate_servicing_loan_core(
    input: &ServicingLoanInput,
    skip_projection: bool,
    payoff_out: Option<(Ymd, &mut Option<Vec<PayoffScheduleDay>>)>,
    late_fee_hook: Option<&mut LateFeeCutoffHook<'_>>,
    post_snapshot_dep_start: Option<usize>,
    payments_to_come: &[(Ymd, i64)],
    skip_paid_back: bool,
) -> Result<ServicingEvaluationReport, String> {
    if let Some(op) = input.opening.as_ref() {
        if op.pending_changes.len() > 500 {
            return Err("opening.pendingChanges exceeds maximum supported length of 500".into());
        }
    }
    let merged_input = if skip_paid_back {
        merge_opening(input)
    } else {
        with_pending_changes(input)
    };
    let input: &ServicingLoanInput = &merged_input;
    // `AMORTIZED`: money paid ahead was split into interest and principal on the terms of the hand-over. A rate, a due date, a
    // skip, or an advance since then splits it differently, so the principal has to move by the difference.
    let handed_over = as_handed_over(input);
    let paid_ahead_then = match &handed_over {
        Some(then) => Some((then, principal_paid_ahead(then)?)),
        None => None,
    };
    let (setup, sched_init, mut run) =
        prepare_loan(input, skip_projection, post_snapshot_dep_start, paid_ahead_then)?;
    let wants_section = |sec: ServicingReportSection| -> bool { wants_report_section(input, sec) };
    let mut payoff_out = payoff_out;
    let is_wo_candidate = input.small_balance_cents > 0 && input.late_fee_rule.is_none();
    let new_payments: Vec<(Ymd, i64)>;

    let ((bill_gap_credits, skipped_set), (mut cls, closing_snapshot, highlights, summary, nsc_final)) = {
        let mut sched = setup.make_schedule_state(sched_init);
        sched.payments_to_come = payments_to_come.to_vec();
        if let Some(cancel_d) = setup.cancel_date_as_of {
            cancel_loan(&setup, &mut run, cancel_d)?;
        } else if input.billing_model == BillingModel::DailySimpleInterest {
            run_dsi_engine(&setup, &mut sched, &mut run, late_fee_hook, &mut payoff_out)?;
        } else if input.billing_model == BillingModel::MonthlyOnBalance {
            run_mob_engine(&setup, &mut sched, &mut run, late_fee_hook, &mut payoff_out)?;
        } else {
            run_amort_engine(&setup, &mut sched, &mut run, late_fee_hook, &mut payoff_out)?;
        }

        new_payments = std::mem::take(&mut sched.new_payments);
        // Drain agreement warnings emitted during schedule rebuilds before post-loop stages.
        run.warnings.append(&mut sched.agreement_warnings);

        let ctx = PostLoopContext {
            input: setup.input,
            skip_projection: setup.skip_projection,
            start: setup.start,
            schedule_start: setup.schedule_start,
            snapshot: setup.snapshot,
            ppy_u32: setup.ppy_u32,
            initial_balance: setup.initial_balance,
            initial_pmt: setup.initial_pmt,
            active_regular_pmt: run.active_regular_pmt,
            closing_regular_pmt: run.closing_regular_pmt,
            balloon_cents: setup.balloon_cents,
            effective_base_rate_m: setup.effective_base_rate_m,
            rate_timeline: &setup.rate_timeline,
            rate_overrides_m: &setup.rate_overrides_m,
            accrual_suspended_as_of_snapshot: setup.accrual_suspended_as_of_snapshot,
            cancel_date_as_of: setup.cancel_date_as_of,
            active_freq: sched.active_freq,
            active_sm_pair: run.active_sm_pair,
            active_io_periods: setup.active_io_periods,
            onboarding_unpaid_count: setup.onboarding_unpaid_count,
            effective_first_anchor: setup.effective_first_anchor,
            effective_anchor_opt: setup.effective_anchor_opt,
            post_last_bill_anchor: run.post_last_bill_anchor,
            use_anchor_for_conv: setup.use_anchor_for_conv,
            opening_parsed: &setup.opening_parsed,
            opening_split_opt: setup.opening_split_opt,
            opening_stub_opt: setup.opening_stub_opt,
            opening_next_bill_int: setup.opening_next_bill_int,
            opening_at_end_int: setup.opening_at_end_int,
            opening_deferred_int: sched.opening_deferred_int,
            opening_charged_through: sched.opening_charged_through,
            opening_prepaid_periods: &sched.opening_prepaid_periods,
            opening_prepaid_io: &sched.opening_prepaid_io,
            opening_prepaid_io_orig_open: &sched.opening_prepaid_io_orig_open,
            parsed_changes: &setup.parsed_changes,
            parsed_int_adjs: &setup.parsed_int_adjs,
            agreement_days: &setup.agreement_days,
            active_due_dates: &setup.active_due_dates,
            period_anchor_days: &run.period_anchor_days,
            period_freqs: &sched.period_freqs,
            period_sm_pairs: &sched.period_sm_pairs,
            anchor_schedule: &sched.anchor_schedule,
            overridden_bill_dates: &sched.overridden_bill_dates,
            skipped_set: &sched.skipped_set,
            skip_interest_rule_by_period: &sched.skip_interest_rule_by_period,
            waived_skip_intervals: &sched.waived_skip_intervals,
            at_end_skip_intervals: &sched.at_end_skip_intervals,
            is_io_bill: &run.is_io_bill,
            next_bill_carried_after: &run.next_bill_carried_after,
            deferred_carried_after: &run.deferred_carried_after,
            at_end_carried_after: &run.at_end_carried_after,
            bill_dates: &run.bill_dates,
            bill_reopen_due_floor: &run.bill_reopen_due_floor,
            bill_period_accrued_by_due: &sched.bill_period_accrued_by_due,
            mob_forced_by_days: &sched.mob_forced_by_days,
            bal_mods: &setup.bal_mods,
            bal_mods_as_of_snapshot: &setup.bal_mods_as_of_snapshot,
            principal_moves: &sched.principal_moves,
            amort_paid_ahead: &sched.amort_paid_ahead,
            amort_refund_moves: &sched.amort_refund_moves,
            dated_fees: &run.dated_fees,
            late_fee_credits: &sched.late_fee_credits,
            default_waterfall: &setup.default_waterfall,
            modifications_records: &run.modifications_records,
            live_recalc_occurred: run.live_recalc_occurred,
            reopened_on_any: run.reopened_on_any,
            applied_due_date_changes: setup.applied_due_date_changes,
            applied_term_changes: setup.applied_term_changes,
            applied_rate_changes: setup.applied_rate_changes,
            applied_payment_changes: setup.applied_payment_changes,
            total_capitalized_principal_cents: run.total_capitalized_principal_cents,
            total_set_aside_from_principal_cents: run.total_set_aside_from_principal_cents,
            total_forgiven_cents: run.total_forgiven_cents,
            written_off_small_balance_cents: run.written_off_small_balance_cents,
            total_refunded_cents: run.total_refunded_cents,
            total_interest_adjustments_cents: setup.total_interest_adjustments_cents,
            settled_origination_fee_rebate_cents: run.settled_origination_fee_rebate_cents,
            closing_at_end_int: run.closing_at_end_int,
            closing_next_bill_paid_int: run.closing_next_bill_paid_int,
            post_maturity_interest_cents: run.post_maturity_interest_cents,
        };
        let mut dsi_closing = DsiClosingState {
            dsi_principal: run.dsi_principal,
            dsi_unpaid_interest: run.dsi_unpaid_interest,
            dsi_closing_unpaid_interest: run.dsi_closing_unpaid_interest,
            dsi_neg_int_adj_credits: run.dsi_neg_int_adj_credits,
            dsi_closing_carry: run.dsi_closing_carry,
            dsi_closing_stretch_origin: run.dsi_closing_stretch_origin,
            dsi_wbp_closing_state: run.dsi_wbp_closing_state,
        };
        let mob_closing = MobClosingState {
            mob_closing_last_assessed: run.mob_closing_last_assessed,
            mob_closing_next_bill_idx: run.mob_closing_next_bill_idx,
            mob_closing_billed_unpaid_interest: run.mob_closing_billed_unpaid_interest,
            mob_closing_open_billed_prin: run.mob_closing_open_billed_prin,
            mob_closing_stub_interest: run.mob_closing_stub_interest,
            mob_closing_split: run.mob_closing_split,
            mob_closing_split_wps: run.mob_closing_split_wps,
            mob_closing_split_deltas: std::mem::take(&mut run.mob_closing_split_deltas),
            mob_closing_charged_ahead: std::mem::take(&mut run.mob_closing_charged_ahead),
            mob_closing_charged_early: std::mem::take(&mut run.mob_closing_charged_early),
        };
        let mut amort_closing = AmortClosingState {
            before_forecast: sched.before_forecast.take(),
            amort_paid_off: run.amort_paid_off,
            amort_forgiven_prin: run.amort_forgiven_prin,
            amort_int_credit_to_prin: run.amort_int_credit_to_prin,
            amort_opening_int_remaining: run.amort_opening_int_remaining,
            amort_closing_split: run.amort_closing_split,
            amort_closing_stub_earned: run.amort_closing_stub_earned,
            amort_unapplied_int_credit_final: run.amort_unapplied_int_credit_final,
            amort_fee_pushed_int_final: run.amort_fee_pushed_int_final,
            amort_io_overpaid_credit_final: run.amort_io_overpaid_credit_final,
            amort_opening_prin_reclass: run.amort_opening_prin_reclass,
            amort_unmatched_refund_prin: run.amort_unmatched_refund_prin,
            amort_prin_timeline_final: run.amort_prin_timeline_final,
            amort_post_near_payoff_final: run.amort_post_near_payoff_final,
            prin_asked_on_last_due: sched
                .last_due_changes
                .iter()
                .map(|&(_, prin, moved)| prin + moved)
                .fold(0i64, i64::saturating_add)
                .saturating_add(
                    sched
                        .asked_when_paid
                        .iter()
                        .map(|&(_, prin)| prin)
                        .fold(0i64, i64::saturating_add),
                ),
        };

        let mut pl_mut = PostLoopMut {
            bills: &mut run.bills,
            deposit_traces: &mut run.deposit_traces,
            accrual_lines: &mut run.accrual_lines,
            warnings: &mut run.warnings,
            paid_off_date: &mut run.paid_off_date,
            set_aside_cents: &mut run.set_aside_cents,
            held_early_payments_cents: &mut run.held_early_payments_cents,
            total_overpayment_cents: &mut run.total_overpayment_cents,
            unused_interest_credit_cents: &mut run.unused_interest_credit_cents,
            closing_next_bill_int: &mut run.closing_next_bill_int,
            closing_at_end_int_for_snap: &mut run.closing_at_end_int_for_snap,
        };
        let payoff_out_pass = if is_wo_candidate {
            None
        } else {
            payoff_out.as_mut().map(|(d, slot)| (*d, &mut **slot))
        };
        let mut cls = classify_bills_and_payoff(&ctx, &mut pl_mut, &dsi_closing, &mut amort_closing, payoff_out_pass)?;
        let mut closing_snapshot = build_closing_handoff(&ctx, &mut pl_mut, &mut dsi_closing, &mob_closing, &amort_closing, &cls)?;
        let (highlights, summary) = build_forecast_and_summary(&ctx, &mut pl_mut, &dsi_closing, &mob_closing, &amort_closing, &mut cls)?;
        super::handoff::refresh_closing_handoff_after_forecast(&ctx, pl_mut.bills, &amort_closing, &cls, &mut closing_snapshot);
        let nsc_final = sched.non_slice_credits_for(&run.bills);
        let bill_gap_credits_out = std::mem::take(&mut sched.bill_gap_credits);
        let skipped_set_out = std::mem::take(&mut sched.skipped_set);
        ((bill_gap_credits_out, skipped_set_out), (cls, closing_snapshot, highlights, summary, nsc_final))
    };

    if input.late_fee_rule.is_some() {
        return evaluate_contract_late_fees(LateFeeEvalArgs {
            input,
            snapshot: setup.snapshot,
            as_known_on: setup.as_known_on,
            base_rate_m: setup.base_rate_m,
            skip_projection: setup.skip_projection,
            rate_timeline: &setup.rate_timeline,
            bill_dates: &run.bill_dates,
            skipped_set: &skipped_set,
            highlights,
            summary,
            tila: setup.tila,
            bills: run.bills,
            deposit_traces: run.deposit_traces,
            fee_ledger: cls.fee_ledger,
            interest_adjustment_records: setup.interest_adjustment_records,
            accrual_lines: run.accrual_lines,
            closing_snapshot,
            warnings: run.warnings,
            modifications_records: run.modifications_records,
            bill_gap_credits: &bill_gap_credits,
            amort_closing_deposits: &run.amort_closing_deposits,
            post_snapshot_dep_start,
            new_payments,
            payments_to_come,
        });
    }

    if input.billing_model == BillingModel::Amortized {
        put_closing_payments_on_bills(&mut run.bills, &mut run.deposit_traces, &run.amort_closing_deposits);
        sync_bill_payment_slices_to_totals(&mut run.bills, &mut run.deposit_traces, &nsc_final);
    } else {
        sync_bill_payment_slices_to_totals(&mut run.bills, &mut run.deposit_traces, &nsc_final);
        split_bill_lines_like_payments(&mut run.bills, &mut run.deposit_traces, None, &[]);
    }

    let markdown_explanation = build_markdown_explanation(input, setup.base_rate_m, &setup.tila, &summary, &highlights);
    let fee_ledger = std::mem::take(&mut cls.fee_ledger);

    let report = ServicingEvaluationReport {
        core_version: env!("CARGO_PKG_VERSION").to_string(),
        loan_id: input.id.clone(),
        loan_name: input.name.clone(),
        snapshot_date: input.snapshot_date.clone(),
        highlights,
        summary,
        tila: if wants_section(ServicingReportSection::Tila) { setup.tila } else { TilaDisclosure::default() },
        bills: if wants_section(ServicingReportSection::Bills) { run.bills } else { Vec::new() },
        deposit_traces: if wants_section(ServicingReportSection::DepositTraces) { run.deposit_traces } else { Vec::new() },
        fee_ledger: if wants_section(ServicingReportSection::FeeLedger) { fee_ledger } else { Vec::new() },
        interest_adjustments: if wants_section(ServicingReportSection::InterestAdjustments) { setup.interest_adjustment_records } else { Vec::new() },
        accrual_lines: if wants_section(ServicingReportSection::AccrualLines) { run.accrual_lines } else { Vec::new() },
        closing_snapshot: if wants_section(ServicingReportSection::ClosingSnapshot) { closing_snapshot } else { ServicingOpeningState::default() },
        markdown_explanation,
        warnings: if wants_section(ServicingReportSection::Warnings) { run.warnings } else { Vec::new() },
        late_fees: Vec::new(),
        modifications: if wants_section(ServicingReportSection::Modifications) { run.modifications_records } else { Vec::new() },
        amounts_asked: Vec::new(),
        certificate: None,
        included_sections: input.include.clone(),
        new_payments,
    };
    if input.small_balance_cents > 0 && input.late_fee_rule.is_none() {
        return resolve_small_balance_writeoff(input, skip_projection, report, payoff_out);
    }
    Ok(report)
}

/// Collect candidate small-balance write-off dates in `[last_due, snapshot]` (chronological, deduped).
pub(crate) fn small_balance_candidate_dates(
    input: &ServicingLoanInput,
    last_due: Ymd,
    snapshot: Ymd,
) -> Vec<Ymd> {
    let as_known_on = input.as_known_on_date.as_deref().and_then(Ymd::parse);
    let known = |entered: &Option<String>| -> bool {
        match (as_known_on, entered.as_deref()) {
            (Some(k), Some(e)) => Ymd::parse(e).is_some_and(|ed| ed <= k),
            _ => true,
        }
    };
    let mut dates = vec![last_due];
    for d in &input.deposits {
        if d.active && known(&d.entered_date) {
            if let Some(ed) = Ymd::parse(&d.effective_date) {
                dates.push(ed);
            }
            if known(&d.return_entered_date) {
                if let Some(rd) = d.returned_date.as_deref().and_then(Ymd::parse) {
                    dates.push(rd);
                }
            }
            for r in &d.refunds {
                if known(&r.entered_date) {
                    if let Some(rd) = Ymd::parse(&r.effective_date) {
                        dates.push(rd);
                    }
                }
            }
        }
    }
    for f in &input.fees {
        if known(&f.entered_date) {
            if let Some(fd) = Ymd::parse(&f.effective_date) {
                dates.push(fd);
            }
            if known(&f.waive_entered_date) {
                if let Some(wd) = f.waived_date.as_deref().and_then(Ymd::parse) {
                    dates.push(wd);
                }
            }
        }
    }
    for a in &input.interest_adjustments {
        if known(&a.entered_date) {
            if let Some(ad) = Ymd::parse(&a.effective_date) {
                dates.push(ad);
            }
        }
    }
    for m in &input.balance_modifications {
        if known(&m.entered_date) {
            if let Some(md) = Ymd::parse(&m.effective_date) {
                dates.push(md);
            }
        }
    }
    for c in &input.changes {
        if known(c.entered_date()) {
            if let Some(cd) = Ymd::parse(c.effective_date()) {
                dates.push(cd);
            }
        }
    }
    dates.retain(|&d| d >= last_due && d <= snapshot);
    dates.sort();
    dates.dedup();
    dates
}

/// Build the probe input used for small-balance write-off detection: clears `smallBalanceCents`
/// and `lateFeeRule`, deactivates deposits returned on or before `snapshot` (causally honoring
/// `returnEnteredDate <= asKnownOnDate`), and clamps known `BACKDATED_REVERSAL` refunds to the
/// deposit's `effectiveDate` so bounced/reversed payments never trigger a false write-off (#329, #338).
pub(crate) fn build_small_balance_probe_base(
    input: &ServicingLoanInput,
    snapshot: Ymd,
) -> (ServicingLoanInput, bool) {
    let as_known_on = input.as_known_on_date.as_deref().and_then(Ymd::parse);
    let mut probe = input.clone();
    probe.small_balance_cents = 0;
    probe.late_fee_rule = None;
    let mut modified_deposits = false;
    for dep in &mut probe.deposits {
        if !dep.active {
            continue;
        }
        let returned_by_snap = event_known_on(&dep.return_entered_date, as_known_on).unwrap_or(false)
            && dep
                .returned_date
                .as_deref()
                .and_then(Ymd::parse)
                .is_some_and(|rd| rd <= snapshot);
        if returned_by_snap {
            dep.active = false;
            modified_deposits = true;
            continue;
        }
        let dep_eff = Ymd::parse(&dep.effective_date);
        for rf in &mut dep.refunds {
            if rf.mode == RefundMode::BackdatedReversal
                && event_known_on(&rf.entered_date, as_known_on).unwrap_or(false)
                && Ymd::parse(&rf.effective_date).is_some_and(|rd| rd <= snapshot)
            {
                if let Some(de) = dep_eff {
                    if Ymd::parse(&rf.effective_date).is_some_and(|rd| rd > de) {
                        rf.effective_date = de.to_iso();
                        modified_deposits = true;
                    }
                }
            }
        }
    }
    (probe, modified_deposits)
}

/// Chronological small-balance write-off (#36, #329, #338): find the earliest candidate date
/// `w_day` in `[maturityDate, snapshotDate]` where `0 < payoff <= smallBalanceCents` (excluding
/// bounced deposits and backdated reversals), then re-run with a synthetic full-remaining
/// forgiveness on `w_day` so later positive receipts leave the loan closed with excess unapplied.
fn resolve_small_balance_writeoff(
    input: &ServicingLoanInput,
    skip_projection: bool,
    report: ServicingEvaluationReport,
    payoff_out: Option<(Ymd, &mut Option<Vec<PayoffScheduleDay>>)>,
) -> Result<ServicingEvaluationReport, String> {
    if input.small_balance_cents <= 0 || input.late_fee_rule.is_some() || report.highlights.is_canceled {
        return Ok(report);
    }
    let Some(snapshot) = Ymd::parse(&input.snapshot_date) else {
        return Ok(report);
    };
    let Some(last_due) = report.summary.maturity_date.as_deref().and_then(Ymd::parse) else {
        return Ok(report);
    };
    if last_due > snapshot {
        return Ok(report);
    }
    let candidates = small_balance_candidate_dates(input, last_due, snapshot);
    let (probe_base, modified_deposits) = build_small_balance_probe_base(input, snapshot);
    let mut trigger: Option<Ymd> = None;
    for w_day in candidates {
        let (paid_in_full, owed) = if w_day == snapshot && !modified_deposits {
            (
                report.highlights.is_paid_in_full,
                report.summary.payoff_quote_cents,
            )
        } else {
            let mut probe = probe_base.clone();
            probe.snapshot_date = w_day.to_iso();
            let r_w = evaluate_servicing_loan_inner(&probe, true, None, None, None, &[])?;
            (
                r_w.highlights.is_paid_in_full,
                r_w.summary.payoff_quote_cents,
            )
        };
        if !paid_in_full && owed > 0 && owed <= input.small_balance_cents {
            trigger = Some(w_day);
            break;
        }
    }
    let Some(w_day) = trigger else {
        if let Some((through, out_slot)) = payoff_out {
            if out_slot.is_none() {
                let mut no_wo = input.clone();
                no_wo.small_balance_cents = 0;
                let _ = evaluate_servicing_loan_inner(&no_wo, skip_projection, Some((through, out_slot)), None, None, &[])?;
            }
        }
        return Ok(report);
    };
    let mut wo_input = input.clone();
    wo_input.small_balance_cents = 0;
    wo_input.late_fee_rule = None;
    wo_input.changes.push(ServicingChange::Forgive {
        id: "__tp_small_balance_writeoff__".into(),
        effective_date: w_day.to_iso(),
        entered_date: None,
        reason: String::new(),
        principal_cents: 0,
        interest_cents: 0,
        fees_cents: 0,
        forgive_remaining: true,
    });
    // Each engine directly books `__tp_small_balance_writeoff__` into `writtenOffSmallBalanceCents`
    // rather than `totalForgivenCents` so later explicit `FORGIVE` events stay separate (#352).
    evaluate_servicing_loan_inner(&wo_input, skip_projection, payoff_out, None, None, &[])
}

fn cancel_loan(setup: &LoanSetup<'_>, run: &mut RunState, cancel_d: Ymd) -> Result<(), String> {
    // Canceled loan (#40): reverse all interest, zero principal, return all applied cash as overpayment
    for &(eff, _, dep) in &setup.indexed_deposits {
        let returned_as_of = deposit_returned_as_of(dep, setup.snapshot, setup.as_known_on)?;
        let applied_now = dep.active && !returned_as_of && !dep.is_adhoc_refund && eff <= setup.snapshot;
        let mut refunded_as_of = 0i64;
        let mut active_refunds = Vec::new();
        for r in &dep.refunds {
            if !event_known_on(&r.entered_date, setup.as_known_on)? {
                continue;
            }
            if Ymd::parse(&r.effective_date).is_some_and(|d| d <= setup.snapshot) {
                refunded_as_of = checked_add_i64(refunded_as_of, r.amount_cents, "refundedCents")?;
                active_refunds.push(r.clone());
            }
        }
        let net_cash = (dep.amount_cents - refunded_as_of).max(0);
        if applied_now {
            run.total_refunded_cents = checked_add_i64(run.total_refunded_cents, refunded_as_of, "totalRefundedCents")?;
            run.total_overpayment_cents = checked_add_i64(run.total_overpayment_cents, net_cash, "unallocatedOverpaymentCents")?;
        }
        run.deposit_traces.push(DepositAllocationTrace {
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
    run.dsi_principal = 0;
    run.dsi_unpaid_interest = 0;
    run.paid_off_date = Some(cancel_d);
    run.amort_paid_off = true;
    Ok(())
}
