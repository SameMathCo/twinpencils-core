use super::engine::evaluate_servicing_loan_with_opts;
use super::helpers::*;
use super::post_loop::*;
use super::rate_timeline::*;
use super::schedule_state::*;
use super::types::*;
use crate::calendar::{
    encode_icma_anchor,
    encode_us30_anchor, moved_period_takes_new_due_day, resolve_rate_millionths,
    try_interest_cents_exact, us30_period_clamps_31st,     DayCountConvention,
};
use crate::date::{days_in_month, Ymd};
use crate::dsi::{
    accrue_across_rates_exact, accrue_within_billing_period, AccrualStretchLine, DsiExactCarry,
    DsiInterestRoundingRule, WithinBillingPeriodAccrual,
};
use crate::rounding::round_rational;
use crate::tila::{
    generate_tila_disclosure_dated_multi_advance, TilaDisclosure, TilaPaymentRow,
};
use crate::{checked_add_i64, checked_sub_i64, i128_to_i64_checked, MAX_MONETARY_CENTS};
use std::collections::{BTreeMap, HashMap, HashSet};

pub(super) struct ForwardCashRefund<'a> {
    pub(super) eff: Ymd,
    pub(super) idx: usize,
    pub(super) refund: ServicingRefund,
    pub(super) linked_dep_id: Option<String>,
    pub(super) adhoc_dep: Option<&'a ServicingDeposit>,
}

pub(super) struct QueuedDeposit<'a> {
    pub(super) exec_date: Ymd,
    pub(super) orig_eff: Ymd,
    pub(super) seq: usize,
    pub(super) dep: &'a ServicingDeposit,
    pub(super) was_held: bool,
    pub(super) initial_refund_counted: bool,
    pub(super) refunded_as_of: i64,
    pub(super) active_refunds_as_of: Vec<ServicingRefund>,
    pub(super) returned_as_of: bool,
}

pub(super) fn park_deposit<'a>(queue: &mut Vec<QueuedDeposit<'a>>, q: QueuedDeposit<'a>) {
    let at = queue.partition_point(|x| (x.exec_date, x.seq) > (q.exec_date, q.seq));
    queue.insert(at, q);
}

/// The due dates known on `day`: a bill added or moved by a later change isn't known yet (#105, #111, #194, #294).
fn dates_known_on<'d>(before: &'d [(Ymd, Vec<Ymd>)], now: &'d [Ymd], day: Ymd, idx: usize) -> &'d [Ymd] {
    before
        .iter()
        .find(|(eff, dates)| *eff > day && dates.len() > idx)
        .map_or(now, |(_, dates)| dates)
}

pub(super) fn init_dep_queue<'a>(indexed_deposits: &[(Ymd, usize, &'a ServicingDeposit)]) -> Vec<QueuedDeposit<'a>> {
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
}

pub(super) fn try_refund_held_deposit(
    rf_ev: &ForwardCashRefund<'_>,
    queue: &mut Vec<QueuedDeposit<'_>>,
    traces: &mut Vec<DepositAllocationTrace>,
    tot_ref: &mut i64,
    cur_prin: i64,
) -> Result<bool, String> {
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
}

pub(super) fn wake_held_deposit(
    queue: &mut [QueuedDeposit<'_>],
    bills: &[ServicingBill],
    bill_dates: &[(Ymd, Ymd)],
    ref_d: Ymd,
) -> bool {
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
}

pub(super) struct LoanSetup<'a> {
    pub(super) input: &'a ServicingLoanInput,
    pub(super) skip_projection: bool,
    pub(super) post_snapshot_dep_start: Option<usize>,
    pub(super) small_balance_wo_change_idx: Option<usize>,
    pub(super) start: Ymd,
    pub(super) schedule_start: Ymd,
    pub(super) snapshot: Ymd,
    pub(super) as_known_on: Option<Ymd>,
    pub(super) base_rate_m: i64,
    pub(super) effective_base_rate_m: i64,
    pub(super) ppy_u32: u32,
    pub(super) max_payments: u32,
    pub(super) p1_due: Option<Ymd>,
    pub(super) initial_balance: i64,
    pub(super) initial_pmt: i64,
    pub(super) balloon_cents: i64,
    pub(super) effective_first_anchor: u8,
    pub(super) effective_anchor_opt: Option<u8>,
    pub(super) use_anchor_for_conv: bool,
    pub(super) use_real_dates_solver: bool,
    pub(super) mob_period_by_days_sched: bool,
    pub(super) mob_extra_by_days_sched: bool,
    pub(super) active_io_periods: u32,
    pub(super) onboarding_unpaid_count: usize,
    pub(super) opening_next_bill_int: i64,
    pub(super) opening_at_end_int: i64,
    pub(super) opening_deferred_int: i64,
    pub(super) opening_exact_carry: Option<DsiExactCarry>,
    pub(super) opening_stub_opt: Option<(Ymd, i64)>,
    pub(super) opening_split_opt: Option<(Ymd, i64, Option<i64>)>,
    pub(super) accrual_suspended_as_of_snapshot: bool,
    pub(super) cancel_date_as_of: Option<Ymd>,
    pub(super) last_bill_date: Ymd,
    pub(super) on_due_date_mode: bool,
    pub(super) fees_last_outside_io: bool,
    pub(super) allow_io_pull_back: bool,
    pub(super) applied_due_date_changes: usize,
    pub(super) applied_term_changes: usize,
    pub(super) applied_rate_changes: usize,
    pub(super) applied_payment_changes: usize,
    pub(super) total_interest_adjustments_cents: i64,
    pub(super) tila: TilaDisclosure,
    pub(super) default_waterfall: Vec<String>,
    pub(super) pay_override_map: HashMap<u32, i64>,
    pub(super) opening_parsed: Option<ParsedOpening<'a>>,
    pub(super) rate_timeline: EffectiveRateTimeline,
    pub(super) rate_overrides_m: Vec<(Ymd, i64)>,
    pub(super) bal_mods: Vec<(Ymd, i64)>,
    pub(super) bal_mods_as_of_snapshot: Vec<(Ymd, i64)>,
    pub(super) agreement_days: Vec<Ymd>,
    pub(super) active_due_dates: Vec<Ymd>,
    pub(super) later_changes: Vec<(Ymd, &'a ServicingChange)>,
    pub(super) parsed_changes: Vec<ParsedChange<'a>>,
    pub(super) parsed_int_adjs: Vec<(Ymd, usize, &'a ServicingInterestAdjustment)>,
    pub(super) interest_adjustment_records: Vec<ServicingInterestAdjustmentRecord>,
    pub(super) modify_events: Vec<ModifyEvent>,
    pub(super) frequency_events: Vec<FrequencyEvent>,
    pub(super) re_age_events: Vec<ReAgeEvent>,
    pub(super) forgive_events: Vec<ForgiveEvent>,
    pub(super) add_to_principal_events: Vec<AddToPrincipalEvent>,
    pub(super) set_aside_events: Vec<SetAsideEvent>,
    pub(super) live_recalc_batches: Vec<LiveRecalcBatch>,
    pub(super) term_recalc_after: Vec<TermRecalcAfter>,
    pub(super) dated_payment_changes: Vec<DatedPaymentChange>,
    pub(super) rate_first_due_by_eff: HashMap<Ymd, Ymd>,
    pub(super) indexed_deposits: Vec<(Ymd, usize, &'a ServicingDeposit)>,
    pub(super) forward_refunds: Vec<ForwardCashRefund<'a>>,
}

impl<'a> LoanSetup<'a> {
    pub(super) fn make_schedule_state<'b>(&'b self, init: ScheduleStateInit) -> ScheduleState<'a, 'b> {
        ScheduleState {
            input: self.input,
            start: self.start,
            schedule_start: self.schedule_start,
            snapshot: self.snapshot,
            ppy_u32: self.ppy_u32,
            max_payments: self.max_payments,
            p1_due: self.p1_due,
            effective_base_rate_m: self.effective_base_rate_m,
            effective_first_anchor: self.effective_first_anchor,
            effective_anchor_opt: self.effective_anchor_opt,
            use_anchor_for_conv: self.use_anchor_for_conv,
            use_real_dates_solver: self.use_real_dates_solver,
            balloon_cents: self.balloon_cents,
            mob_period_by_days_sched: self.mob_period_by_days_sched,
            mob_extra_by_days_sched: self.mob_extra_by_days_sched,
            active_io_periods: self.active_io_periods,
            initial_balance: self.initial_balance,
            opening_at_end_int: self.opening_at_end_int,
            pay_override_map: &self.pay_override_map,
            onboarding_unpaid_count: self.onboarding_unpaid_count,
            opening_next_bill_int: self.opening_next_bill_int,
            opening_parsed: &self.opening_parsed,
            rate_timeline: &self.rate_timeline,
            rate_overrides_m: &self.rate_overrides_m,
            bal_mods_as_of_snapshot: &self.bal_mods_as_of_snapshot,
            agreement_days: &self.agreement_days,
            later_changes: &self.later_changes,
            modify_events: &self.modify_events,
            frequency_events: &self.frequency_events,
            re_age_events: &self.re_age_events,
            forgive_events: &self.forgive_events,
            add_to_principal_events: &self.add_to_principal_events,
            set_aside_events: &self.set_aside_events,
            live_recalc_batches: &self.live_recalc_batches,
            term_recalc_after: &self.term_recalc_after,
            dated_payment_changes: &self.dated_payment_changes,
            rate_first_due_by_eff: &self.rate_first_due_by_eff,
            fees_last_outside_io: self.fees_last_outside_io,
            allow_io_pull_back: self.allow_io_pull_back,
            agreement_warnings: init.agreement_warnings,
            anchor_schedule: init.anchor_schedule,
            bill_period_accrued_by_due: init.bill_period_accrued_by_due,
            added_on: init.added_on,
            due_dates_before: init.due_dates_before,
            payments_until: Vec::new(),
            skip_interest_rule_by_period: init.skip_interest_rule_by_period,
            skip_agreed_on: init.skip_agreed_on,
            waived_skip_intervals: init.waived_skip_intervals,
            at_end_skip_intervals: init.at_end_skip_intervals,
            last_agreement: init.last_agreement,
            advance_payments: init.advance_payments,
            reopened_by_advance: false,
            last_due: init.last_due,
            skipped_set: init.skipped_set,
            skipped_month_int: init.skipped_month_int,
            principal_moves: init.principal_moves,
            amort_refund_moves: init.amort_refund_moves,
            amort_int_credit_spilled_dates: init.amort_int_credit_spilled_dates,
            amort_paid_ahead: init.amort_paid_ahead,
            io_taken_off: init.io_taken_off,
            io_closed: init.io_closed,
            io_end: init.io_end,
            sm_pair: init.sm_pair,
            active_freq: init.active_freq,
            period_freqs: init.period_freqs,
            period_sm_pairs: init.period_sm_pairs,
            overridden_bill_dates: init.overridden_bill_dates,
            mob_forced_by_days: init.mob_forced_by_days,
            opening_deferred_int: init.opening_deferred_int,
            opening_charged_through: init.opening_charged_through,
            reclass_paid_ahead: init.reclass_paid_ahead,
            taken_off_due_bills: false,
            last_bill_asked_on: None,
            last_due_changes: Vec::new(),
            asked_when_paid: Vec::new(),
            before_forecast: None,
            bills_reopened: false,
            rebuilt_on: None,
            interest_charged_to: init.interest_charged_to,
            modify_settled: init.modify_settled,
            modify_phase_a_unpaid_int: init.modify_phase_a_unpaid_int,
            bill_gap_credits: init.bill_gap_credits,
            late_fee_credits: init.late_fee_credits,
            fee_gap_day: None,
            opening_prepaid_periods: init.opening_prepaid_periods,
            opening_prepaid_io: init.opening_prepaid_io,
            opening_prepaid_io_orig_open: init.opening_prepaid_io_orig_open,
            paid_month_cut: None,
            recalc_day: None,
            modify_keep_day: None,
            new_payments: Vec::new(),
            payments_to_come: Vec::new(),
        }
    }
}

pub(super) struct ScheduleStateInit {
    pub(super) agreement_warnings: Vec<ServicingWarning>,
    pub(super) anchor_schedule: Vec<(Ymd, u8)>,
    pub(super) bill_period_accrued_by_due: HashMap<Ymd, i64>,
    pub(super) added_on: Vec<Ymd>,
    pub(super) due_dates_before: Vec<(Ymd, Vec<Ymd>)>,
    pub(super) skip_interest_rule_by_period: HashMap<u32, SkipInterestRule>,
    pub(super) skip_agreed_on: HashMap<u32, Ymd>,
    pub(super) waived_skip_intervals: Vec<(Ymd, Ymd)>,
    pub(super) at_end_skip_intervals: Vec<(Ymd, Ymd)>,
    pub(super) last_agreement: Option<(Ymd, usize)>,
    pub(super) advance_payments: BTreeMap<Ymd, i64>,
    pub(super) last_due: Option<Ymd>,
    pub(super) skipped_set: HashSet<u32>,
    pub(super) skipped_month_int: Vec<i64>,
    pub(super) principal_moves: Vec<(Ymd, i64)>,
    pub(super) amort_refund_moves: Vec<(Ymd, i64)>,
    pub(super) amort_int_credit_spilled_dates: HashSet<Ymd>,
    pub(super) amort_paid_ahead: Vec<(Ymd, i64)>,
    pub(super) io_taken_off: HashMap<u32, i64>,
    pub(super) io_closed: HashSet<u32>,
    pub(super) io_end: usize,
    pub(super) sm_pair: [u8; 2],
    pub(super) active_freq: PaymentFrequency,
    pub(super) period_freqs: Vec<PaymentFrequency>,
    pub(super) period_sm_pairs: Vec<[u8; 2]>,
    pub(super) overridden_bill_dates: HashSet<Ymd>,
    pub(super) mob_forced_by_days: HashSet<u32>,
    pub(super) opening_deferred_int: i64,
    pub(super) opening_charged_through: Option<Ymd>,
    pub(super) reclass_paid_ahead: bool,
    pub(super) interest_charged_to: Ymd,
    pub(super) modify_settled: Vec<bool>,
    pub(super) modify_phase_a_unpaid_int: Vec<Option<i64>>,
    pub(super) bill_gap_credits: Vec<BillGapCreditRecord>,
    pub(super) late_fee_credits: Vec<LateFeeCreditTuple>,
    pub(super) opening_prepaid_periods: Vec<PrepaidPeriodTuple>,
    pub(super) opening_prepaid_io: Vec<bool>,
    pub(super) opening_prepaid_io_orig_open: Vec<i64>,
}

pub(super) struct RunState {
    pub(super) bills: Vec<ServicingBill>,
    pub(super) bill_dates: Vec<(Ymd, Ymd)>,
    pub(super) deferred_carried_after: Vec<i64>,
    pub(super) next_bill_carried_after: Vec<i64>,
    pub(super) at_end_carried_after: Vec<i64>,
    pub(super) is_io_bill: Vec<bool>,
    pub(super) bill_reopen_due_floor: Vec<Option<Ymd>>,
    pub(super) period_anchor_days: Vec<u8>,
    pub(super) dated_fees: Vec<DatedFeeState>,
    pub(super) deposit_traces: Vec<DepositAllocationTrace>,
    pub(super) accrual_lines: Vec<AccrualStretchLine>,
    pub(super) warnings: Vec<ServicingWarning>,
    pub(super) modifications_records: Vec<ServicingModificationRecord>,
    pub(super) active_regular_pmt: i64,
    pub(super) active_sm_pair: [u8; 2],
    pub(super) post_last_bill_anchor: u8,
    pub(super) set_aside_cents: i64,
    pub(super) total_capitalized_principal_cents: i64,
    pub(super) total_set_aside_from_principal_cents: i64,
    pub(super) total_set_aside_from_interest_cents: i64,
    pub(super) total_refunded_cents: i64,
    pub(super) total_overpayment_cents: i64,
    pub(super) total_forgiven_cents: i64,
    pub(super) written_off_small_balance_cents: i64,
    pub(super) held_early_payments_cents: i64,
    pub(super) unused_interest_credit_cents: i64,
    pub(super) settled_origination_fee_rebate_cents: i64,
    pub(super) paid_off_date: Option<Ymd>,
    pub(super) settled_on_any: Option<Ymd>,
    pub(super) reopened_on_any: Option<Ymd>,
    pub(super) live_recalc_occurred: bool,
    pub(super) modify_idx: usize,
    pub(super) frequency_idx: usize,
    pub(super) re_age_idx: usize,
    pub(super) live_recalc_idx: usize,
    pub(super) processed_fwd_refund: Vec<bool>,
    pub(super) closing_at_end_int: i64,
    pub(super) closing_next_bill_int: i64,
    pub(super) closing_next_bill_paid_int: i64,
    pub(super) closing_at_end_int_for_snap: i64,
    pub(super) closing_regular_pmt: i64,
    pub(super) dsi_principal: i64,
    pub(super) dsi_unpaid_interest: i64,
    pub(super) dsi_cursor: Ymd,
    pub(super) dsi_bal_mod_idx: usize,
    pub(super) amort_paid_off: bool,
    pub(super) amort_settled_on: Option<Ymd>,
    pub(super) amort_closing_deposits: Vec<String>,
    pub(super) amort_forgiven_prin: i64,
    pub(super) amort_int_credit_to_prin: i64,
    pub(super) amort_forgiven_int: i64,
    pub(super) amort_opening_int_remaining: i64,
    pub(super) mob_closing_last_assessed: Option<Ymd>,
    pub(super) mob_closing_next_bill_idx: usize,
    pub(super) mob_closing_billed_unpaid_interest: i64,
    pub(super) mob_closing_open_billed_prin: i64,
    pub(super) mob_closing_stub_interest: i64,
    pub(super) mob_closing_split: Option<(Ymd, i64, Option<i64>)>,
    pub(super) mob_closing_split_wps: Option<(Ymd, i64, Option<i64>)>,
    pub(super) mob_closing_split_deltas: Vec<ServicingOpeningSplitDelta>,
    pub(super) mob_closing_charged_ahead: Vec<ServicingOpeningPrepaidPeriod>,
    /// Interest of a month that a payment ahead of its due date was charged: the bill index and the amount (#378).
    pub(super) mob_closing_charged_early: Vec<(usize, i64)>,
    pub(super) amort_closing_split: Option<(Ymd, i64, Option<i64>)>,
    pub(super) amort_closing_stub_earned: Option<i64>,
    pub(super) dsi_closing_unpaid_interest: i64,
    pub(super) dsi_neg_int_adj_credits: i64,
    pub(super) dsi_pre_freq_skip_done: HashSet<(Ymd, Ymd)>,
    pub(super) dsi_closing_carry: Option<DsiExactCarry>,
    pub(super) dsi_closing_stretch_origin: Option<(Ymd, i64, Option<DsiExactCarry>)>,
    pub(super) dsi_wbp_closing_state: Option<WithinBillingPeriodAccrual>,
    pub(super) amort_unapplied_int_credit_final: i64,
    pub(super) amort_fee_pushed_int_final: i64,
    pub(super) amort_io_overpaid_credit_final: i64,
    pub(super) amort_opening_prin_reclass: i64,
    pub(super) amort_unmatched_refund_prin: i64,
    pub(super) amort_prin_timeline_final: Vec<(Ymd, i64)>,
    pub(super) amort_post_near_payoff_final: Option<(Ymd, i64, i64)>,
    pub(super) post_maturity_interest_cents: i64,
}

#[allow(unused_variables, unused_mut)]
pub(super) fn prepare_loan<'a>(
    input: &'a ServicingLoanInput,
    skip_projection: bool,
    post_snapshot_dep_start: Option<usize>,
    paid_ahead_then: Option<(&ServicingLoanInput, i64)>,
) -> Result<(LoanSetup<'a>, ScheduleStateInit, RunState), String> {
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
    let agreement_warnings_init: Vec<ServicingWarning> = Vec::new();

    if let Some(why) = option_without_effect(input) {
        return Err(why);
    }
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
        let calc = &rule.calculation;
        match calc.mode {
            LateFeeCalcMode::FlatCents => {
                if calc.flat_cents.is_none() {
                    return Err("lateFeeRule.calculation with mode 'FLAT_CENTS' requires flatCents".into());
                }
            }
            LateFeeCalcMode::PercentOfUnpaid | LateFeeCalcMode::PercentOfInstallment => {
                if calc.rate_bps.is_none() && calc.rate_pct.is_none() {
                    let mode_name = match calc.mode {
                        LateFeeCalcMode::PercentOfUnpaid => "PERCENT_OF_UNPAID",
                        LateFeeCalcMode::PercentOfInstallment => "PERCENT_OF_INSTALLMENT",
                        LateFeeCalcMode::FlatCents => "FLAT_CENTS",
                    };
                    return Err(format!(
                        "lateFeeRule.calculation with mode '{}' requires rateBps or ratePct",
                        mode_name
                    ));
                }
                if calc.flat_cents.is_some() {
                    return Err(
                        "lateFeeRule.calculation has flatCents without mode 'FLAT_CENTS'".into(),
                    );
                }
            }
        }
    }
    let is_zero_term_opening = input
        .opening
        .as_ref()
        .is_some_and(|op| op.payments_left == 0 && op.next_due_date.trim().is_empty())
        && input.term_extension_months == 0;
    // Money set aside is on the bills as well, as principal (#292).
    let is_zero_principal_opening = input.opening.as_ref().is_some_and(|op| {
        let on_bills = op.unpaid_bills.iter().fold(0i64, |sum, ub| {
            sum.saturating_add(match (ub.remaining_principal_cents, ub.remaining_interest_cents) {
                (Some(rp), _) => rp.max(0),
                (None, Some(ri)) => ub.remaining_cents.saturating_sub(ri).max(0),
                (None, None) => ub.remaining_cents.max(0),
            })
        });
        op.principal_cents == 0 && on_bills <= op.set_aside_cents.max(0)
    });
    if !(0..=MAX_MONETARY_CENTS).contains(&input.principal_cents)
        || (input.principal_cents == 0 && !is_zero_principal_opening)
    {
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
    if let Some(pct_bps) = input.delinquency_threshold_pct_bps {
        if !(1..=10_000).contains(&pct_bps) {
            return Err("delinquencyThresholdPctBps must be 1..=10000".into());
        }
        if input.delinquency_threshold_cents > 0 {
            return Err(
                "delinquencyThresholdCents and delinquencyThresholdPctBps are mutually exclusive (Rule L-1)"
                    .into(),
            );
        }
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
    if (total_terms == 0 && !is_zero_term_opening) || total_terms > max_payments {
        return Err(format!(
            "Total payments must be 1..{} for {:?} (40-year limit)",
            max_payments, input.payment_frequency
        ));
    }
    if input.interest_only_periods > 0 && input.interest_only_periods >= total_terms {
        return Err("interestOnlyPeriods must be less than total payments".into());
    }
    let balloon_cents = input.balloon_payment_cents.unwrap_or(0);
    if balloon_cents < 0 || (balloon_cents > 0 && balloon_cents >= input.principal_cents) {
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
        // Hardening (#293): disallow nested `withoutLateFees` to prevent recursive DoS.
        if let Some(wlf) = op.without_late_fees.as_deref() {
            if wlf.without_late_fees.is_some() {
                return Err("opening.withoutLateFees must not be nested".into());
            }
            if wlf.as_of != op.as_of {
                return Err("opening.withoutLateFees.asOf must be the same day as opening.asOf".into());
            }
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
            || !(0..=MAX_MONETARY_CENTS).contains(&op.unallocated_overpayment_cents)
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
        if let Some(cp) = op.current_period_payment_cents {
            if !(1..=MAX_MONETARY_CENTS).contains(&cp) {
                return Err("opening.currentPeriodPaymentCents out of supported range".into());
            }
        }
        if let Some(n) = op.current_period_payment_count {
            if n == 0 || n > max_payments {
                return Err("opening.currentPeriodPaymentCount out of supported range".into());
            }
        }
        if let Some(da) = op.delinquency_paid_ahead_cents {
            if !(0..=MAX_MONETARY_CENTS).contains(&da) {
                return Err("opening.delinquencyPaidAheadCents out of supported range".into());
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
        if let Some(paid) = op.current_period_paid_interest_cents {
            if !(0..=MAX_MONETARY_CENTS).contains(&paid) {
                return Err("opening.currentPeriodPaidInterestCents out of supported range".into());
            }
        }
        if op.prepaid_future_periods.len() > 1200 {
            return Err("opening.prepaidFuturePeriods exceeds maximum supported length of 1200".into());
        }
        if op.earlier_due_dates.len() > 1200 {
            return Err("opening.earlierDueDates exceeds maximum supported length of 1200".into());
        }
        if op.held_payments.len() > 1200 {
            return Err("opening.heldPayments exceeds maximum supported length of 1200".into());
        }
        if let Some(d) = op.signed_start_date.iter().chain(&op.earlier_due_dates).find(|d| Ymd::parse(d).is_none()) {
            return Err(format!("Invalid date in opening.signedStartDate or opening.earlierDueDates: {d}"));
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
            if ub.delinquency_remaining_cents.is_some_and(|r| !(0..=ub.remaining_cents).contains(&r)) {
                return Err("opening.unpaidBills delinquencyRemainingCents out of range".into());
            }
            if let Some(orig) = ub.original_total_due_cents {
                if orig < ub.remaining_cents || orig > MAX_MONETARY_CENTS {
                    return Err("opening.unpaidBills originalTotalDueCents out of range".into());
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
            if let Some(cl) = ub.charged_late_fee_cents {
                if !(0..=MAX_MONETARY_CENTS).contains(&cl) {
                    return Err("opening.unpaidBills chargedLateFeeCents out of range".into());
                }
            }
            parsed_unpaid_bills.push((
                d,
                ub.remaining_cents,
                ub.remaining_principal_cents,
                ub.remaining_interest_cents,
            ));
        }
        for sd in &op.current_period_split_deltas {
            if Ymd::parse(&sd.date).is_none() {
                return Err(format!("Invalid opening.currentPeriodSplitDeltas date: {}", sd.date));
            }
            if sd.delta_cents.abs() > MAX_MONETARY_CENTS {
                return Err("opening.currentPeriodSplitDeltas deltaCents out of range".into());
            }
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
    check_rate_clamp(
        base_rate_m_raw,
        None,
        &input.start_date,
        false,
        false,
        &mut warnings,
    );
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
    let mut small_balance_wo_change_idx: Option<usize> = None;
    let mut re_age_events: Vec<(Ymd, String, bool)> = Vec::new();
    let mut add_to_principal_events: Vec<AddToPrincipalEvent> = Vec::new();
    let mut set_aside_events: Vec<SetAsideEvent> = Vec::new();
    let mut modify_events: Vec<ModifyEvent> = Vec::new();
    let mut frequency_events: Vec<FrequencyEvent> = Vec::new();
    let mut rate_first_due_by_eff: HashMap<Ymd, Ymd> = HashMap::new();

    for pc in &parsed_changes {
        match pc.change {
            ServicingChange::Forgive {
                id,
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
                if *principal_cents == 0
                    && *interest_cents == 0
                    && *fees_cents == 0
                    && !*forgive_remaining
                {
                    warnings.push(ServicingWarning {
                        code: "NO_OP_CHANGE".into(),
                        id: Some(id.clone()),
                        date: Some(pc.eff.to_iso()),
                        message: format!(
                            "FORGIVE '{id}' specifies no principal, interest, fees, or forgiveRemaining and has no effect."
                        ),
                    });
                }
                if pc.eff <= snapshot {
                    if id == "__tp_small_balance_writeoff__" {
                        small_balance_wo_change_idx = Some(pc.idx);
                    }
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
                if fd < pc.eff {
                    return Err(format!(
                        "MODIFY '{}' firstDueDate {} cannot be before effectiveDate {}",
                        id, fd, pc.eff
                    ));
                }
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
                Some(po) => po.op.current_period_clamp_31st.unwrap_or_else(|| match po.current_period_start {
                    Some(ps) => us30_period_clamps_31st(ps, po.next_due, first_due_anchor_day),
                    None => first_due_anchor_day >= 30,
                }),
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
    let tila = if need_tila && total_terms > 0 && input.principal_cents > 0 {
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
                            !input.partial_months.period_length_is_by_days() && input.partial_months.extra_principal_is_by_days(),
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
    let mut opening_sa_already_on_bills = 0i64;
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
        opening_sa_already_on_bills = past_due_principal
            .saturating_sub(op.principal_cents)
            .max(0)
            .min(opening_set_aside_cents);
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
    // #298.13: Align `paymentOverrides[].period` with `dueDateOverrides[].period` under `opening`:
    // `period: 1` targets the first future bill (`nextDueDate`), skipping `opening.unpaidBills`.
    let pay_override_offset: u32 = if opening_parsed.is_some() {
        onboarding_unpaid_count as u32
    } else {
        0
    };
    let shifted_pay_override_map: HashMap<u32, i64> = if pay_override_offset > 0 {
        pay_override_map
            .into_iter()
            .map(|(p, c)| (p.saturating_add(pay_override_offset), c))
            .collect()
    } else {
        pay_override_map
    };
    let pay_override_map = shifted_pay_override_map;
    // #335 item 2: align skippedPeriods with paymentOverrides and dueDateOverrides (1 = first future bill after hand-over).
    if onboarding_unpaid_count > 0 && !skipped_set.is_empty() {
        let offset = onboarding_unpaid_count as u32;
        skipped_set = skipped_set
            .into_iter()
            .map(|p| p.saturating_add(offset))
            .collect();
    }
    let total_bills_init = active_due_dates.len() as u32;
    let future_bills_init = active_due_dates.len().saturating_sub(onboarding_unpaid_count) as u32;
    for &sp in &input.skipped_periods {
        let max_sp = if opening_parsed.is_some() { future_bills_init } else { total_bills_init };
        if sp == 0 || sp > max_sp {
            warnings.push(ServicingWarning {
                code: "SKIPPED_PERIOD_OUT_OF_RANGE".into(),
                id: None,
                date: None,
                message: format!(
                    "skippedPeriods entry {sp} is outside the valid range 1..={max_sp} and has no effect."
                ),
            });
        }
    }
    for po in &input.payment_overrides {
        let target = po.period.saturating_add(pay_override_offset);
        if po.period == 0 || target > total_bills_init {
            warnings.push(ServicingWarning {
                code: "UNUSED_PAYMENT_OVERRIDE".into(),
                id: None,
                date: None,
                message: format!(
                    "paymentOverrides entry for period {} matches no bill on the schedule.",
                    po.period
                ),
            });
        }
    }
    for dov in &input.due_date_overrides {
        let valid_range = if opening_parsed.is_some() {
            let has_pre_opening = due_override_map
                .values()
                .any(|&d| opening_parsed.as_ref().is_some_and(|op| d < op.as_of));
            if has_pre_opening {
                dov.period >= 1 && dov.period <= total_bills_init
            } else {
                dov.period >= 1 && dov.period <= future_bills_init
            }
        } else {
            dov.period >= 1 && dov.period <= total_bills_init
        };
        if !valid_range {
            warnings.push(ServicingWarning {
                code: "UNUSED_DUE_DATE_OVERRIDE".into(),
                id: None,
                date: Some(dov.due_date.clone()),
                message: format!(
                    "dueDateOverrides entry for period {} ({}) matches no bill on the schedule.",
                    dov.period, dov.due_date
                ),
            });
        }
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
    // Parse opening.prepaidFuturePeriods before applying changes so a DUE_DATE after handoff can shift prepaid bills (#313 Point 7).
    let opening_current_period_payment_cents: Option<i64> = opening_parsed
        .as_ref()
        .and_then(|po| po.op.current_period_payment_cents);
    let opening_current_period_payment_count: usize = opening_parsed
        .as_ref()
        .and_then(|po| po.op.current_period_payment_count)
        .unwrap_or(1) as usize;
    let mut opening_prepaid_io: Vec<bool> = Vec::new();
    let mut opening_prepaid_io_orig_open: Vec<i64> = Vec::new();
    let mut opening_prepaid_periods: Vec<PrepaidPeriodTuple> = opening_parsed
        .as_ref()
        .map(|po| {
            let mut list = Vec::new();
            for pp in &po.op.prepaid_future_periods {
                let (Some(ps), Some(dd)) = (Ymd::parse(&pp.period_start), Ymd::parse(&pp.due_date)) else {
                    continue;
                };
                list.push((ps, dd, pp.opening_balance_cents, pp.paid_interest_cents));
                opening_prepaid_io.push(pp.interest_only);
                opening_prepaid_io_orig_open.push(pp.opening_balance_cents);
            }
            list
        })
        .unwrap_or_default();
    // #373: A running period starting after `opening.asOf` means bills due up to then were paid before hand-over.
    // Without `prepaidFuturePeriods`, walk due dates back from `currentPeriodStart` so `SKIP`/`DUE_DATE` can still name them.
    if let Some((po, start)) = opening_parsed.as_ref().and_then(|po| Some((po, po.current_period_start?))) {
        if opening_prepaid_periods.is_empty() {
            let anchor = po.op.current_period_anchor_day.unwrap_or(first_due_anchor_day);
            let mut due = start;
            while due > po.as_of && opening_prepaid_periods.len() < 1200 {
                let Some(before) = due_date_before(due, input.payment_frequency, anchor, active_sm_pair) else {
                    break;
                };
                opening_prepaid_periods.insert(0, (before, due, 0, 0));
                opening_prepaid_io.insert(0, false);
                opening_prepaid_io_orig_open.insert(0, 0);
                due = before;
            }
        }
    }
    let opening_prepaid_periods_before: Vec<(Ymd, Ymd)> = opening_prepaid_periods
        .iter()
        .map(|&(ps, dd, _, _)| (ps, dd))
        .collect();

    // #194, #294: The due dates before each change so an advance, `TERM`, or `RATE` uses the dates known on its day.
    let mut due_dates_before: Vec<(Ymd, Vec<Ymd>)> = Vec::new();

    for pc in &parsed_changes {
        if pc.eff > snapshot {
            if !matches!(
                pc.change,
                ServicingChange::Rate { .. }
                    | ServicingChange::AccrualSuspend { .. }
                    | ServicingChange::AccrualResume { .. }
            ) {
                warnings.push(ServicingWarning {
                    code: "CHANGE_AFTER_SNAPSHOT".into(),
                    id: Some(pc.change.id().to_string()),
                    date: Some(pc.eff.to_iso()),
                    message: format!(
                        "Change '{}' has effectiveDate {} after snapshotDate {} and is not applied to this report's bills.",
                        pc.change.id(),
                        pc.eff,
                        snapshot
                    ),
                });
            }
            continue;
        }
        due_dates_before.push((pc.eff, active_due_dates.clone()));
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
                // #373 / #378: A bill paid before the hand-over has nothing left to skip, matching a single-run evaluation.
                // A bill paid only in part (e.g. under BY_DAYS) is still among the bills to come.
                let paid_before = !active_due_dates.contains(&target_due)
                    && opening_prepaid_periods.iter().any(|pp| pp.1 == target_due);
                let pos = match active_due_dates.iter().position(|&d| d == target_due) {
                    Some(p) => p,
                    None if is_later || paid_before => 0,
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
                let already_paid = paid_before || if has_prior_payment {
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
                    None => {
                        if let Some(pp_pos) = opening_prepaid_periods.iter().position(|pp| pp.1 == target_due) {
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
                            if input.payment_frequency == PaymentFrequency::SemiMonthly {
                                active_sm_pair = PaymentFrequency::default_semi_monthly_pair(target_anchor);
                            }
                            post_last_bill_anchor =
                                input.payment_frequency.month_end_due_day(input.convention, target_anchor, active_sm_pair);
                            let old_last_pp_due = opening_prepaid_periods.last().map(|pp| pp.1);
                            opening_prepaid_periods[pp_pos].1 = new_due;
                            let mut prev_shifted = new_due;
                            let mut step_idx = 0u32;
                            for pp in opening_prepaid_periods.iter_mut().skip(pp_pos + 1) {
                                step_idx += 1;
                                let shifted = if input.payment_frequency == PaymentFrequency::Monthly {
                                    new_due.add_months(step_idx as i32, Some(target_anchor))
                                } else if input.payment_frequency == PaymentFrequency::SemiMonthly {
                                    PaymentFrequency::next_semi_monthly_on_pair(prev_shifted, active_sm_pair, false)
                                } else {
                                    input.payment_frequency.due_date_for_period(new_due, step_idx)
                                };
                                pp.0 = prev_shifted;
                                pp.1 = shifted;
                                prev_shifted = shifted;
                            }
                            // #373: `MONTHLY_ON_BALANCE` charged that month only up to its old due date.
                            if input.billing_model == BillingModel::Amortized && opening_charged_through == old_last_pp_due {
                                opening_charged_through = Some(prev_shifted);
                            }
                            for k in onboarding_unpaid_count..active_due_dates.len() {
                                step_idx += 1;
                                let shifted = if input.payment_frequency == PaymentFrequency::Monthly {
                                    new_due.add_months(step_idx as i32, Some(target_anchor))
                                } else if input.payment_frequency == PaymentFrequency::SemiMonthly {
                                    PaymentFrequency::next_semi_monthly_on_pair(prev_shifted, active_sm_pair, false)
                                } else {
                                    input.payment_frequency.due_date_for_period(new_due, step_idx)
                                };
                                overridden_bill_dates_init.remove(&active_due_dates[k]);
                                active_due_dates[k] = shifted;
                                active_change_ids[k].push(id.clone());
                                period_anchor_days[k] = post_last_bill_anchor;
                                period_sm_pairs[k] = active_sm_pair;
                                prev_shifted = shifted;
                            }
                            continue;
                        }
                        if is_later {
                            0
                        } else {
                            return Err(not_a_due_date("DUE_DATE", id, target_due, &active_due_dates));
                        }
                    }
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
            Some(po) => po.op.current_period_clamp_31st.unwrap_or_else(|| match po.current_period_start {
                Some(ps) => us30_period_clamps_31st(ps, p1_due, feb_day),
                None => feb_day >= 30,
            }),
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
    

    // Map per-term fees (#335 item 2: align with paymentOverrides/dueDateOverrides when opening has unpaid bills)
    let mut fee_map: HashMap<u32, i64> = HashMap::new();
    let fee_offset = if opening_parsed.is_some() { onboarding_unpaid_count as u32 } else { 0 };
    for f in &input.per_term_fees {
        if !(0..=MAX_MONETARY_CENTS).contains(&f.fee_cents) {
            return Err(format!("Per-term fee must be 0..{}", MAX_MONETARY_CENTS));
        }
        let mapped_p = f.period.saturating_add(fee_offset);
        let entry = fee_map.entry(mapped_p).or_insert(0);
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
            bill_due_date: None,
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
            Some(s) => Some(
                Ymd::parse(s)
                    .ok_or_else(|| format!("Invalid fee billDueDate for {}: {}", f.id, s))?,
            ),
            None => None,
        };
        dated_fees.push(DatedFeeState {
            id: f.id.clone(),
            effective_date: eff,
            amount_cents: f.amount_cents,
            kind: f.kind,
            waived_date: waived,
            bill_due_date: bill_due_date_opt,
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

    // A month that was paid in full before the hand-over takes its interest at the new rate and on the new balance too; the rest
    // of that payment went to principal.
    if let Some((then, _)) = paid_ahead_then.filter(|_| !opening_prepaid_periods.is_empty()) {
        let rates_then = build_effective_rate_timeline(then, base_rate_m, as_known_on, &clamp_rate_m)?;
        let mut moves: Vec<DatedCents> = bal_mods.iter().copied().filter(|&(d, _)| d >= schedule_start).collect();
        moves.extend(set_aside_events.iter().map(|e| (e.eff, -e.principal_cents)));
        moves.extend(forgive_events.iter().map(|e| (e.0, -e.2)));
        moves.retain(|&(d, _)| d <= snapshot);
        moves.sort_by_key(|&(d, _)| d);
        let mut left = initial_balance;
        for (_, amount) in &mut moves {
            *amount = (*amount).max(-left);
            left = checked_add_i64(left, *amount, "openingPrepaidMoves")?;
        }
        let mut shift = 0i64;
        for ((ps, dd, balance, paid_interest), &(ps_before, dd_before)) in opening_prepaid_periods
            .iter_mut()
            .zip(opening_prepaid_periods_before.iter())
        {
            let interest = |principal: i64, from_d: Ymd, to_d: Ymd, moved: Vec<DatedCents>, base: i64, rates: &[(Ymd, i64)], anc: Option<u8>, anc_sched: &[(Ymd, u8)]| {
                CutMonth { from: from_d, so_far: 0, balance: principal, moved }.interest(to_d, |cents, from, to| {
                    crate::dsi::accrue_across_rates_and_anchors(
                        cents, from, to, base, rates, input.convention, input.rounding_mode,
                        anc, anc_sched, ppy_u32, None, None,
                    )
                    .map(|(interest, _)| interest)
                })
            };
            // #373: What was paid was counted with the due day of that time.
            let before = interest(*balance, ps_before, dd_before, Vec::new(), rates_then.base_rate_m, &rates_then.effective_schedule, orig_anchor_opt, &[])?;
            *balance = checked_sub_i64(*balance, shift, "openingPrepaidBalance")?.max(0);
            let now = interest(*balance, *ps, *dd, moves.clone(), effective_base_rate_m, &rate_overrides_m, effective_anchor_opt, &anchor_schedule)?;
            if *paid_interest == before && now != before {
                *paid_interest = now;
                shift = checked_add_i64(
                    shift,
                    checked_sub_i64(before, now, "openingPrepaidInterest")?,
                    "openingPrepaidInterest",
                )?;
            }
        }
        initial_balance = checked_sub_i64(initial_balance, shift, "openingPrepaidInterest")?.max(0);
        bill_build_start_balance =
            checked_sub_i64(bill_build_start_balance, shift, "openingPrepaidInterest")?.max(0);
    }

    // 1. Build scheduled bills (Issue #23: never bill more than agreed payment; carry excess interest forward)
    let mut current_pmt = initial_pmt;
    let mut current_rate_m = effective_base_rate_m;
    let mut balance = bill_build_start_balance;
    // Interest-only bills are counted on the principal that is owed, the bills after them on the plan's balance.
    let plan_over_principal = if input.billing_model == BillingModel::Amortized && opening_parsed.is_some() {
        checked_sub_i64(bill_build_start_balance, initial_balance, "planOverPrincipal")?
    } else {
        0
    };
    let mut prev_due = if let Some(po) = &opening_parsed {
        if input.billing_model != BillingModel::DailySimpleInterest {
            opening_charged_through
                .filter(|&ct| {
                    active_due_dates
                        .get(onboarding_unpaid_count)
                        .copied()
                        .or(po.next_due)
                        .is_none_or(|nd| ct < nd)
                })
                .or(po.current_period_start)
                .unwrap_or(schedule_start)
        } else {
            // #373: A `DUE_DATE` may have moved the due date of the last bill paid before hand-over.
            opening_prepaid_periods
                .last()
                .map(|pp| pp.1)
                .or(po.current_period_start)
                .unwrap_or(schedule_start)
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
    let mut rem_opening_sa: i64 = (opening_set_aside_cents - opening_sa_already_on_bills).max(0);
    let mut skip_next_bill_add: i64 = opening_next_bill_int;
    let mut skip_at_end_interest: i64 = opening_at_end_int;
    let mut skipped_month_int: Vec<i64> = vec![0; active_due_dates.len()];
    let mut waived_skip_intervals: Vec<(Ymd, Ymd)> = Vec::new();
    let mut at_end_skip_intervals: Vec<(Ymd, Ymd)> = Vec::new();
    let mob_period_by_days_sched = input.partial_months.period_length_is_by_days();
    let mob_extra_by_days_sched = input.partial_months.extra_principal_is_by_days();
    let mut bill_period_accrued_by_due_init: HashMap<Ymd, i64> = HashMap::new();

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

    // How many of the bills `from..to` were skipped by an agreement up to `day` (#294).
    let skipped_by = |day: Ymd, from: usize, to: usize| {
        (from..to)
            .map(|k| (k + 1) as u32)
            .filter(|p| skipped_set.contains(p) && skip_agreed_on.get(p).is_none_or(|&d| d <= day))
            .count()
    };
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
                    reopened: None,
                    cut_cents: 0,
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

        let io_gap = if (idx.saturating_sub(onboarding_unpaid_count) as u32) < active_io_periods && period < total_terms {
            plan_over_principal.min(balance)
        } else {
            0
        };
        let mut opening_before_mod = checked_sub_i64(balance, io_gap, "openingBalanceCents")?.max(0);
        let mut mod_delta = 0i64;
        let mut mod_in_paid_month = false;
        let mut period_mods: Vec<(Ymd, i64)> = Vec::new();
        // #145 Small #2: A balance advance dated on a due date counts from the next bill onward (not the bill due that day).
        while mod_idx < bal_mods.len()
            && (bal_mods[mod_idx].0 < due
                || (idx + 1 == active_due_dates.len() && bal_mods[mod_idx].0 == due))
        {
            let (md, amt) = bal_mods[mod_idx];
            mod_idx += 1;
            if md <= snapshot {
                if input.billing_model == BillingModel::Amortized && md < period_start {
                    // A month that was paid before the hand-over: this bill's month opens with the new balance.
                    opening_before_mod = checked_add_i64(opening_before_mod, amt, "openingBalanceCents")?.max(0);
                    mod_in_paid_month = true;
                    continue;
                }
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
                    !mob_period_by_days_sched && mob_extra_by_days_sched,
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
                                &anchor_schedule,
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
                        &anchor_schedule,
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
                        !mob_period_by_days_sched && mob_extra_by_days_sched,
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
                        !mob_period_by_days_sched && mob_extra_by_days_sched,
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
            let use_wbp_sched = input.billing_model == BillingModel::DailySimpleInterest
                && input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod;
            let mut wbp_period_state = if use_wbp_sched && idx == onboarding_unpaid_count {
                opening_exact_carry
                    .map(WithinBillingPeriodAccrual::from_carry)
                    .unwrap_or_else(WithinBillingPeriodAccrual::new)
            } else {
                WithinBillingPeriodAccrual::new()
            };
            let wbp_due_slice = [due];
            for &(md, amt) in &period_mods {
                if md < seg_cursor {
                    continue;
                }
                if md > seg_cursor {
                    if seg_bal > 0 {
                        let seg_int = if use_wbp_sched {
                            accrue_within_billing_period(
                                seg_bal,
                                seg_cursor,
                                md,
                                effective_base_rate_m,
                                &rate_overrides_m,
                                input.convention,
                                input.rounding_mode,
                                anchor_d,
                                &anchor_schedule,
                                sched_ppy_u32,
                                &wbp_due_slice,
                                &mut wbp_period_state,
                                None,
                                None,
                            )?
                            .0
                        } else {
                            accrue_across_rates_exact(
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
                            )?
                            .0
                        };
                        period_accrued = checked_add_i64(period_accrued, seg_int, "periodAccruedInterestCents")?;
                    }
                    seg_cursor = md;
                }
                seg_bal = checked_add_i64(seg_bal, amt, "segmentBalanceCents")?.max(0);
            }
            if due > seg_cursor && seg_bal > 0 {
                let tail_int = if use_wbp_sched {
                    accrue_within_billing_period(
                        seg_bal,
                        seg_cursor,
                        due,
                        effective_base_rate_m,
                        &rate_overrides_m,
                        input.convention,
                        input.rounding_mode,
                        anchor_d,
                        &anchor_schedule,
                        sched_ppy_u32,
                        &wbp_due_slice,
                        &mut wbp_period_state,
                        None,
                        None,
                    )?
                    .0
                } else {
                    accrue_across_rates_exact(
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
                    )?
                    .0
                };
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
        bill_period_accrued_by_due_init.insert(due, period_accrued);

        let adjusted_balance = checked_add_i64(
            checked_add_i64(opening_before_mod, io_gap, "openingBalanceCents")?,
            mod_delta,
            "openingBalanceCents",
        )?
        .max(0);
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
                    let dates = dates_known_on(&due_dates_before, &active_due_dates, *t_eff, idx);
                    let rem_dates = if non_io_start < dates.len() {
                        &dates[non_io_start..]
                    } else {
                        &dates[idx..]
                    };
                    let skipped = skipped_by(
                        *t_eff,
                        dates.len().saturating_sub(rem_dates.len()),
                        dates.len().saturating_sub(1),
                    );
                    let r_now = rate_timeline.contract_rate_at(*t_eff).0;
                    current_pmt = if use_real_dates_solver && skipped == 0 {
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
                        calc_pmt_equal(balance, r_now, rem_dates.len().saturating_sub(skipped).max(1) as u32)
                    };
                }
                cids.push(t_id.clone());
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
        // #364: On the day that temporary rate ends the new payment is worked out after the day's payments (ADR 0011),
        // as in one piece: until then the bills keep the payment they were handed over with.
        let ends_carried_rate = |d: Ymd| {
            rate_timeline
                .temporary
                .iter()
                .any(|&(from, until, _, rule)| until == d && rule == RateChangePaymentRule::Recalculate && payment_follows(from))
        };
        let rate_rule = if raw_rate_rule == RateChangePaymentRule::Recalculate
            && new_rate_entry.is_some_and(|(d, _)| payment_follows(d) || ends_carried_rate(d))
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
        let recalc_mod_now = (mod_delta != 0 || mod_in_paid_month) && input.contract_payment_cents.is_none();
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
                    let dates = dates_known_on(&due_dates_before, &active_due_dates, md, idx);
                    if dates.is_empty() || idx >= dates.len() {
                        continue;
                    }
                    let last = dates.len() - 1;
                    let first = idx.max(onboarding_unpaid_count + active_io_periods as usize).min(last);
                    let skipped = skipped_by(md, first, last);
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
                let agreed = new_rate_entry.map_or(snapshot, |(d, _)| d);
                let rem_dates = &dates_known_on(&due_dates_before, &active_due_dates, agreed, idx)[idx..];
                if balance > 0 && !rem_dates.is_empty() {
                    let skipped = skipped_by(agreed, idx, idx + rem_dates.len().saturating_sub(1));
                    current_pmt = if use_real_dates_solver && skipped == 0 {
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
                        calc_pmt_equal(balance, new_rate_m, rem_dates.len().saturating_sub(skipped).max(1) as u32)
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
                    None => {
                        let base_pmt = if bills.len() >= onboarding_unpaid_count
                            && bills.len()
                                < onboarding_unpaid_count
                                    .saturating_add(opening_current_period_payment_count)
                        {
                            opening_current_period_payment_cents.unwrap_or(current_pmt)
                        } else {
                            current_pmt
                        };
                        (base_pmt - scra_interest_reduction).max(0)
                    }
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
            reopened: None,
            cut_cents: 0,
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
            closing_balance_cents: checked_sub_i64(closing, io_gap, "closingBalanceCents")?.max(0),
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
        if let Some((_, principal_then)) = paid_ahead_then {
            let principal_now: i64 = bills
                .iter()
                .skip(onboarding_unpaid_count)
                .map(|b| b.paid_principal_cents)
                .fold(0i64, i64::saturating_add);
            initial_balance = checked_sub_i64(
                initial_balance,
                checked_sub_i64(principal_now, principal_then, "openingPaidAheadSplit")?,
                "openingPaidAheadSplit",
            )?;
        }
    }

    // Issue #68, #82, #97, #98, #105, #106: Unified live chronological recalculation / tail rebuild!
    // Changes already entered for a later date (e.g. temporary rate `until > snapshot`) belong in the bills too (#105).
    let last_bill_date = bill_dates
        .last()
        .map_or(snapshot, |&(_, d)| d.max(snapshot));
    let mut init_period_freqs = vec![input.payment_frequency; bills.len()];
    if let Some((as_of, pf)) = opening_parsed
        .as_ref()
        .and_then(|po| po.op.current_period_payment_frequency.map(|pf| (po.as_of, pf)))
    {
        if let Some((fi, _)) = bill_dates.iter().enumerate().find(|&(_, &(_, d))| d > as_of) {
            init_period_freqs[fi] = pf;
        }
    }
    let bal_mods_as_of_snapshot: Vec<(Ymd, i64)> = bal_mods
        .iter()
        .copied()
        .filter(|(d, _)| *d <= snapshot)
        .collect();


    let mut live_recalc_map: HashMap<Ymd, LiveRecalcBatch> = HashMap::new();
    fn ensure_batch(map: &mut HashMap<Ymd, LiveRecalcBatch>, d: Ymd) -> &mut LiveRecalcBatch {
        map.entry(d).or_insert(LiveRecalcBatch {
            ev_date: d,
            first_due_override: None,
            recalc_payment: false,
            scra_reduction: None,
            only_if_reopened: false,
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
    // Issue #98 & #280: Any RE_AGE triggers a clean tail rebuild on its date so the old last bill
    // doesn't hold a premature remainder (without new bills, `moveMissedToEnd: false` puts missed
    // amounts on the last bill or spills across trailing free bills under an agreed payment).
    for &(re_d, _, _) in &re_age_events {
        if re_d <= snapshot {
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
    // SKIP and PAYMENT are planned into the first schedule. A new advance after a payoff makes
    // new bills, so plan them again on the change's day when reopened by an advance (#289).
    if input.billing_model != BillingModel::Amortized {
        for d in skip_agreed_on
            .values()
            .copied()
            .chain(dated_payment_changes.iter().map(|c| c.1))
        {
            if d <= snapshot && !live_recalc_batches.iter().any(|b| b.ev_date == d) {
                live_recalc_batches.push(LiveRecalcBatch {
                    ev_date: d,
                    first_due_override: None,
                    recalc_payment: false,
                    scra_reduction: None,
                    only_if_reopened: true,
                });
            }
        }
    }
    live_recalc_batches.sort_by_key(|b| b.ev_date);

    let mut active_regular_pmt = initial_pmt;
    let mut set_aside_cents = opening_set_aside_cents;
    let mut total_capitalized_principal_cents = 0i64;
    let mut total_set_aside_from_principal_cents = 0i64;
    let mut total_set_aside_from_interest_cents = 0i64;
    let mut modifications_records: Vec<ServicingModificationRecord> = Vec::new();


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

    let fees_last_outside_io = !input.fees_count_toward_delinquency
        && input.allocation_strategy == AllocationStrategy::CustomOrder
        && !input.custom_waterfall.is_empty()
        && !input.custom_waterfall.first().is_some_and(|b| b == "FEES");
    let allow_io_pull_back = matches!(
        input.allocation_strategy,
        AllocationStrategy::Fifo | AllocationStrategy::CustomOrder
    );

    let init_principal_moves: Vec<(Ymd, i64)> = if input.billing_model == BillingModel::DailySimpleInterest {
        opening_parsed
            .as_ref()
            .map(|po| {
                let ps = po
                    .current_period_start
                    .or(opening_charged_through)
                    .unwrap_or(schedule_start);
                po.op
                    .current_period_split_deltas
                    .iter()
                    .filter_map(|sd| {
                        let d = Ymd::parse(&sd.date)?;
                        (d > ps && d <= po.as_of && sd.delta_cents != 0)
                            .then_some((d, sd.delta_cents))
                    })
                    .collect()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let mut sched_init = ScheduleStateInit {
        agreement_warnings: agreement_warnings_init,
        anchor_schedule,
        bill_period_accrued_by_due: bill_period_accrued_by_due_init,
        added_on,
        due_dates_before,
        skip_interest_rule_by_period,
        skip_agreed_on,
        waived_skip_intervals,
        at_end_skip_intervals,
        last_agreement: None,
        advance_payments,
        last_due: bill_dates.last().map(|&(_, d)| d),
        skipped_set,
        skipped_month_int,
        principal_moves: init_principal_moves,
        amort_refund_moves: Vec::new(),
        amort_int_credit_spilled_dates: HashSet::new(),
        amort_paid_ahead: if input.billing_model == BillingModel::Amortized {
            opening_parsed
                .as_ref()
                .map(|po| {
                    let ps = po
                        .current_period_start
                        .or(opening_charged_through)
                        .unwrap_or(schedule_start);
                    po.op
                        .current_period_split_deltas
                        .iter()
                        .filter_map(|sd| {
                            let d = Ymd::parse(&sd.date)?;
                            (d > ps && d <= po.as_of && sd.delta_cents != 0)
                                .then_some((d, sd.delta_cents))
                        })
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        },
        io_taken_off: HashMap::new(),
        io_closed: HashSet::new(),
        io_end: onboarding_unpaid_count + active_io_periods as usize,
        sm_pair: active_sm_pair,
        active_freq: input.payment_frequency,
        period_freqs: init_period_freqs,
        period_sm_pairs,
        overridden_bill_dates: overridden_bill_dates_init,
        mob_forced_by_days: init_mob_forced_by_days,
        opening_deferred_int,
        opening_charged_through,
        reclass_paid_ahead: false,
        interest_charged_to: schedule_start,
        modify_settled: vec![false; modify_events.len()],
        modify_phase_a_unpaid_int: vec![None; modify_events.len()],
        bill_gap_credits: Vec::new(),
        late_fee_credits: Vec::new(),
        opening_prepaid_periods: Vec::new(),
        opening_prepaid_io: Vec::new(),
        opening_prepaid_io_orig_open: Vec::new(),
    };
    let mut modify_idx = 0usize;
    let mut frequency_idx = 0usize;
    let mut re_age_idx = 0usize;
    let mut live_recalc_idx = 0usize;
    let mut live_recalc_occurred = false;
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
            let ref_ymd = Ymd::parse(&r.effective_date).ok_or_else(|| {
                format!(
                    "Invalid refund date for {} on deposit {}: {}",
                    r.id, dep.id, r.effective_date
                )
            })?;
            if ref_ymd < eff {
                return Err(format!(
                    "Refund {} date {} precedes deposit {} effectiveDate {}",
                    r.id, ref_ymd, dep.id, eff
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
            if !rd_str.trim().is_empty() {
                let rd = Ymd::parse(rd_str)
                    .ok_or_else(|| format!("Invalid returnedDate on deposit {}: {}", dep.id, rd_str))?;
                if rd < eff {
                    return Err(format!(
                        "Deposit {} returnedDate {} precedes effectiveDate {}",
                        dep.id, rd, eff
                    ));
                }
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
    let on_due_date_mode = input.early_installments == EarlyInstallmentRule::OnDueDate;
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
    sched_init.opening_prepaid_periods = opening_prepaid_periods;
    sched_init.opening_prepaid_io = opening_prepaid_io;
    sched_init.opening_prepaid_io_orig_open = opening_prepaid_io_orig_open;

    let mut total_refunded_cents = 0i64;
    let mut total_overpayment_cents = opening_parsed
        .as_ref()
        .map_or(0, |po| po.op.unallocated_overpayment_cents);
    let mut total_forgiven_cents = 0i64;
    let mut written_off_small_balance_cents = 0i64;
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
    let mob_closing_next_bill_idx: usize = 0;
    let mut mob_closing_billed_unpaid_interest: i64 = 0;
    let mut mob_closing_open_billed_prin: i64 = 0;
    let mut closing_at_end_int: i64 = 0;
    let mut closing_next_bill_int: i64 = 0;
    let mut closing_next_bill_paid_int: i64 = 0;
    let mut closing_at_end_int_for_snap: i64 = 0;
    let mut mob_closing_stub_interest: i64 = 0;
    let mut mob_closing_split: Option<(Ymd, i64, Option<i64>)> = None;
    let mut mob_closing_split_wps: Option<(Ymd, i64, Option<i64>)> = None;
    let mob_closing_split_deltas: Vec<ServicingOpeningSplitDelta> = Vec::new();
    let mob_closing_charged_ahead: Vec<ServicingOpeningPrepaidPeriod> = Vec::new();
    let mob_closing_charged_early: Vec<(usize, i64)> = Vec::new();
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
    let mut amort_unmatched_refund_prin: i64 = 0;
    let mut amort_prin_timeline_final: Vec<(Ymd, i64)> = Vec::new();
    let mut amort_post_near_payoff_final: Option<(Ymd, i64, i64)> = None;


    let setup = LoanSetup {
        input,
        skip_projection,
        post_snapshot_dep_start,
        small_balance_wo_change_idx,
        start,
        schedule_start,
        snapshot,
        as_known_on,
        base_rate_m,
        effective_base_rate_m,
        ppy_u32,
        max_payments,
        p1_due,
        initial_balance,
        initial_pmt,
        balloon_cents,
        effective_first_anchor,
        effective_anchor_opt,
        use_anchor_for_conv,
        use_real_dates_solver,
        mob_period_by_days_sched,
        mob_extra_by_days_sched,
        active_io_periods,
        onboarding_unpaid_count,
        opening_next_bill_int,
        opening_at_end_int,
        opening_deferred_int,
        opening_exact_carry,
        opening_stub_opt,
        opening_split_opt,
        accrual_suspended_as_of_snapshot,
        cancel_date_as_of,
        last_bill_date,
        on_due_date_mode,
        fees_last_outside_io,
        allow_io_pull_back,
        applied_due_date_changes,
        applied_term_changes,
        applied_rate_changes,
        applied_payment_changes,
        total_interest_adjustments_cents,
        tila,
        default_waterfall,
        pay_override_map,
        opening_parsed,
        rate_timeline,
        rate_overrides_m,
        bal_mods,
        bal_mods_as_of_snapshot,
        agreement_days,
        active_due_dates,
        later_changes,
        parsed_changes,
        parsed_int_adjs,
        interest_adjustment_records,
        modify_events,
        frequency_events,
        re_age_events,
        forgive_events,
        add_to_principal_events,
        set_aside_events,
        live_recalc_batches,
        term_recalc_after,
        dated_payment_changes,
        rate_first_due_by_eff,
        indexed_deposits,
        forward_refunds,
    };
    let run = RunState {
        bills,
        bill_dates,
        deferred_carried_after,
        next_bill_carried_after,
        at_end_carried_after,
        is_io_bill,
        bill_reopen_due_floor,
        period_anchor_days,
        dated_fees,
        deposit_traces,
        accrual_lines,
        warnings,
        modifications_records,
        active_regular_pmt,
        active_sm_pair,
        post_last_bill_anchor,
        set_aside_cents,
        total_capitalized_principal_cents,
        total_set_aside_from_principal_cents,
        total_set_aside_from_interest_cents,
        total_refunded_cents,
        total_overpayment_cents,
        total_forgiven_cents,
        written_off_small_balance_cents,
        held_early_payments_cents,
        unused_interest_credit_cents,
        settled_origination_fee_rebate_cents,
        paid_off_date,
        settled_on_any,
        reopened_on_any,
        live_recalc_occurred,
        modify_idx,
        frequency_idx,
        re_age_idx,
        live_recalc_idx,
        processed_fwd_refund,
        closing_at_end_int,
        closing_next_bill_int,
        closing_next_bill_paid_int,
        closing_at_end_int_for_snap,
        closing_regular_pmt,
        dsi_principal,
        dsi_unpaid_interest,
        dsi_cursor,
        dsi_bal_mod_idx,
        amort_paid_off,
        amort_settled_on,
        amort_closing_deposits,
        amort_forgiven_prin,
        amort_int_credit_to_prin,
        amort_forgiven_int,
        amort_opening_int_remaining,
        mob_closing_last_assessed,
        mob_closing_next_bill_idx,
        mob_closing_billed_unpaid_interest,
        mob_closing_open_billed_prin,
        mob_closing_stub_interest,
        mob_closing_split,
        mob_closing_split_wps,
        mob_closing_split_deltas,
        mob_closing_charged_ahead,
        mob_closing_charged_early,
        amort_closing_split,
        amort_closing_stub_earned,
        dsi_closing_unpaid_interest,
        dsi_neg_int_adj_credits,
        dsi_pre_freq_skip_done,
        dsi_closing_carry,
        dsi_closing_stretch_origin,
        dsi_wbp_closing_state,
        amort_unapplied_int_credit_final,
        amort_fee_pushed_int_final,
        amort_io_overpaid_credit_final,
        amort_opening_prin_reclass,
        amort_unmatched_refund_prin,
        amort_prin_timeline_final,
        amort_post_near_payoff_final,
        post_maturity_interest_cents: 0,
    };
    Ok((setup, sched_init, run))
}
