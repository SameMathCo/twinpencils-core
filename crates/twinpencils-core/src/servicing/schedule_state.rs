use super::helpers::*;
use super::post_loop::{LateFeeCreditTuple, ParsedOpening, PrepaidPeriodTuple};
use super::rate_timeline::*;
use super::types::*;
use crate::calendar::{
    encode_icma_anchor, encode_us30_anchor,
    moved_period_takes_new_due_day, try_interest_cents_exact, us30_period_clamps_31st,
    us30_rest_clamps_31st, DayCountConvention,
};
use crate::date::{days_in_month, Ymd};
use crate::dsi::{
    accrue_across_rates_and_anchors, accrue_across_rates_and_anchors_with_carry,
    accrue_across_rates_exact, accrue_within_billing_period, DsiExactCarry,
    DsiInterestRoundingRule, WithinBillingPeriodAccrual,
};
use crate::rounding::round_rational;
use crate::{checked_add_i64, checked_sub_i64, i128_to_i64_checked, MAX_MONETARY_CENTS};
use std::collections::{BTreeMap, HashMap, HashSet};

pub(super) type ScraReduction = (i64, i64, Option<Ymd>);
pub(super) type InterestToTuple = (Ymd, i64, i64);
pub(super) type ForgiveEvent = (Ymd, usize, i64, i64, i64, bool);
pub(super) type ReAgeEvent = (Ymd, String, bool);
pub(super) type TermRecalcAfter = (Ymd, TermChangePaymentRule, String, Option<Ymd>);
pub(super) type DatedPaymentChange = (String, Ymd, Ymd, Option<Ymd>, i64);

#[derive(Clone, Debug)]
pub(super) struct AddToPrincipalEvent {
    pub(super) eff: Ymd,
    pub(super) _idx: usize,
    pub(super) interest: Option<AddToPrincipalAmount>,
    pub(super) fees: Option<AddToPrincipalAmount>,
}
#[derive(Clone, Debug)]
pub(super) struct SetAsideEvent {
    pub(super) eff: Ymd,
    pub(super) _idx: usize,
    pub(super) principal_cents: i64,
    pub(super) interest_cents: i64,
}
#[derive(Clone, Debug)]
pub(super) struct ModifyEvent {
    pub(super) id: String,
    pub(super) eff: Ymd,
    pub(super) _idx: usize,
    pub(super) first_due: Ymd,
    pub(super) annual_rate_m: Option<i64>,
    pub(super) payments: Option<u32>,
    pub(super) payment_cents: Option<i64>,
    pub(super) unpaid_interest: ModifyUnpaidInterestRule,
    pub(super) past_due_bills: ModifyPastDueBillsRule,
    pub(super) set_aside_cents: i64,
}
#[derive(Clone, Debug)]
pub(super) struct FrequencyEvent {
    pub(super) id: String,
    pub(super) eff: Ymd,
    pub(super) _idx: usize,
    pub(super) payment_frequency: PaymentFrequency,
    pub(super) first_due: Ymd,
    pub(super) due_day: Option<u8>,
    pub(super) due_days: Option<[u8; 2]>,
    pub(super) payments: Option<u32>,
    pub(super) payment_rule: TermChangePaymentRule,
    pub(super) payment_cents: Option<i64>,
}

#[derive(Clone, Debug)]
pub(super) struct LiveRecalcBatch {
    pub(super) ev_date: Ymd,
    pub(super) first_due_override: Option<Ymd>,
    pub(super) recalc_payment: bool,
    pub(super) scra_reduction: Option<ScraReduction>, // (old_rate_m, new_rate_m, until_opt)
    /// Only for a loan reopened by a post-payoff advance: its new bills do not know this day's `SKIP`/`PAYMENT` yet (#289).
    pub(super) only_if_reopened: bool,
}

#[derive(Clone, Copy)]
pub(super) struct LiveRecalcContext {
    pub(super) real_principal: i64,
    /// `(cursor_date, unpaid_interest, at_end_deferred_interest)` for DSI/MOB, `None` for AMORTIZED.
    pub(super) interest_to: Option<InterestToTuple>,
    /// Index into `bal_mods_as_of_snapshot` already included in `real_principal`.
    pub(super) bal_mods_applied: usize,
    pub(super) cur_set_aside: i64,
    /// Unpaid active dated fees as of `snapshot` that future AMORTIZED payments will pay before principal (#123).
    pub(super) future_unpaid_dated_fees: i64,
    /// Unpaid opening interest as of `snapshot` that future AMORTIZED payments will pay before billed principal (#138).
    pub(super) future_opening_int: i64,
    /// Unapplied interest credit as of `snapshot` that future AMORTIZED payments will shift from interest to principal (#138).
    pub(super) future_int_credit: i64,
    /// Exact fractional-cent carry at `interest_to.0` for DSI tail rebuilds (#196 Small #4).
    pub(super) dsi_carry: Option<DsiExactCarry>,
}

/// What the payoff of the snapshot counts on (`AMORTIZED`), from before changes after the snapshot planned the bills to come again (#371).
pub(super) struct BeforeForecast {
    /// Balance and `balanceModCents` of every bill.
    pub(super) balances: Vec<(i64, i64)>,
    pub(super) principal_moves: Vec<(Ymd, i64)>,
    pub(super) amort_refund_moves: Vec<(Ymd, i64)>,
}

/// Payments of one day: what was open on the bills before them, for each payment its id,
/// the dated fees and added interest it paid, its cash, and how much of each filled a gap on a bill (#366, #381 Point 11).
pub(super) struct FeeGapDay {
    pub(super) day: Ymd,
    pub(super) rem_before: Vec<i64>,
    pub(super) paid: Vec<(String, i64, i64, i64, i64, i64)>,
    pub(super) applied: Vec<(usize, i64, i64, i64, i64)>,
    pub(super) lfc_start: usize,
    pub(super) bgc_start: usize,
}

pub(super) struct ScheduleState<'a, 'b> {
    // Read-only setup references
    pub(super) input: &'a ServicingLoanInput,
    pub(super) start: Ymd,
    pub(super) schedule_start: Ymd,
    pub(super) snapshot: Ymd,
    pub(super) ppy_u32: u32,
    pub(super) max_payments: u32,
    pub(super) p1_due: Option<Ymd>,
    pub(super) effective_base_rate_m: i64,
    pub(super) effective_first_anchor: u8,
    pub(super) effective_anchor_opt: Option<u8>,
    pub(super) use_anchor_for_conv: bool,
    pub(super) use_real_dates_solver: bool,
    pub(super) balloon_cents: i64,
    pub(super) mob_period_by_days_sched: bool,
    pub(super) mob_extra_by_days_sched: bool,
    pub(super) active_io_periods: u32,
    pub(super) initial_balance: i64,
    pub(super) opening_at_end_int: i64,
    pub(super) pay_override_map: &'b HashMap<u32, i64>,
    pub(super) onboarding_unpaid_count: usize,
    pub(super) opening_next_bill_int: i64,
    pub(super) opening_parsed: &'b Option<ParsedOpening<'a>>,
    pub(super) rate_timeline: &'b EffectiveRateTimeline,
    pub(super) rate_overrides_m: &'b [(Ymd, i64)],
    pub(super) bal_mods_as_of_snapshot: &'b [(Ymd, i64)],
    pub(super) agreement_days: &'b [Ymd],
    pub(super) later_changes: &'b [(Ymd, &'a ServicingChange)],
    pub(super) modify_events: &'b [ModifyEvent],
    pub(super) frequency_events: &'b [FrequencyEvent],
    pub(super) re_age_events: &'b [ReAgeEvent],
    pub(super) forgive_events: &'b [ForgiveEvent],
    pub(super) add_to_principal_events: &'b [AddToPrincipalEvent],
    pub(super) set_aside_events: &'b [SetAsideEvent],
    pub(super) live_recalc_batches: &'b [LiveRecalcBatch],
    pub(super) term_recalc_after: &'b [TermRecalcAfter],
    pub(super) dated_payment_changes: &'b [DatedPaymentChange],
    pub(super) rate_first_due_by_eff: &'b HashMap<Ymd, Ymd>,
    pub(super) fees_last_outside_io: bool,
    pub(super) allow_io_pull_back: bool,

    // Mutable schedule state (formerly 35 RefCell/Cell locals)
    pub(super) agreement_warnings: Vec<ServicingWarning>,
    pub(super) anchor_schedule: Vec<(Ymd, u8)>,
    pub(super) bill_period_accrued_by_due: HashMap<Ymd, i64>,
    pub(super) added_on: Vec<Ymd>,
    /// The due dates before each change, by the day of the change (#294).
    pub(super) due_dates_before: Vec<(Ymd, Vec<Ymd>)>,
    /// `(firstDueDate, payment before it)` of each recalculated payment that starts with a later bill (#294).
    pub(super) payments_until: Vec<(Ymd, i64)>,
    pub(super) skip_interest_rule_by_period: HashMap<u32, SkipInterestRule>,
    pub(super) skip_agreed_on: HashMap<u32, Ymd>,
    pub(super) waived_skip_intervals: Vec<(Ymd, Ymd)>,
    pub(super) at_end_skip_intervals: Vec<(Ymd, Ymd)>,
    pub(super) last_agreement: Option<(Ymd, usize)>,
    pub(super) advance_payments: BTreeMap<Ymd, i64>,
    /// A new advance reopened the loan after a payoff (#289).
    pub(super) reopened_by_advance: bool,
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
    /// While the later bills are rebuilt: part of what was set aside or forgiven came off due bills.
    pub(super) taken_off_due_bills: bool,
    /// `AMORTIZED`: the last due date whose bill already asks all that was owed that day (#277).
    pub(super) last_bill_asked_on: Option<Ymd>,
    /// `(bill, principal added, interest turned into principal)` where bills were set to what is owed on the last due date (#277).
    pub(super) last_due_changes: Vec<(usize, i64, i64)>,
    /// `AMORTIZED`: principal that late fees and added interest pushed onto the last bill, paid before its due date.
    pub(super) asked_when_paid: Vec<(usize, i64)>,
    /// `AMORTIZED`: what the payoff of the snapshot counts on, from before later changes planned the bills to come again (#371).
    pub(super) before_forecast: Option<BeforeForecast>,
    /// `AMORTIZED`: a refund or advance reopened the loan and rebuilt the bills, so they carry what is owed (#278).
    pub(super) bills_reopened: bool,
    /// The day whose changes are in the bills already, before that day's payments (#280).
    pub(super) rebuilt_on: Option<Ymd>,
    pub(super) interest_charged_to: Ymd,
    pub(super) modify_settled: Vec<bool>,
    pub(super) modify_phase_a_unpaid_int: Vec<Option<i64>>,
    pub(super) bill_gap_credits: Vec<BillGapCreditRecord>,
    pub(super) late_fee_credits: Vec<LateFeeCreditTuple>,
    /// Fees that payments of one day paid, to fill the gap they leave on that day's bills (#366).
    pub(super) fee_gap_day: Option<FeeGapDay>,
    pub(super) opening_prepaid_periods: Vec<PrepaidPeriodTuple>,
    pub(super) opening_prepaid_io: Vec<bool>,
    pub(super) opening_prepaid_io_orig_open: Vec<i64>,
    /// First day and balance of the month paid before the hand-over that a new payment frequency cuts.
    pub(super) paid_month_cut: Option<(Ymd, i64)>,
    /// What the payments of a recalc day leave for the new payment (#313 Q D, #315).
    pub(super) recalc_day: Option<RecalcDayPayments>,
    /// Pre-payment state of a `MODIFY(pastDueBills: KEEP)` day so paying open bills does not change the new plan.
    pub(super) modify_keep_day: Option<ModifyKeepDaySnapshot>,
    /// Day and amount of each new payment that was worked out (#363).
    pub(super) new_payments: Vec<(Ymd, i64)>,
    /// Internal override of post-snapshot recalculated payments (#363).
    pub(super) payments_to_come: Vec<(Ymd, i64)>,
}

/// Pre-payment principal and unpaid interest snapshot for a `MODIFY(pastDueBills: KEEP)` day.
#[derive(Clone, Copy, Debug)]
pub(super) struct ModifyKeepDaySnapshot {
    pub(super) day: Ymd,
    pub(super) mod_prin: i64,
    pub(super) mod_open_int: i64,
}

/// A recalc day with an unpaid bill, as its first payment found it (#313 Q D, #315).
#[derive(Clone, Copy, Debug)]
pub(super) struct RecalcDayPayments {
    pub(super) day: Ymd,
    /// The balance the new payment starts from: the one before the day's payments, less the principal they pay beyond
    /// the bills. `None`: use `from_real_pre` or real principal (#114).
    pub(super) bal: Option<i64>,
    /// Pre-payment `(real_principal, unpaid_interest, open_due_ip_sum, open_billed_int, dsi_carry)` when `from_real` is true.
    pub(super) from_real_pre: Option<(i64, i64, i64, i64, Option<DsiExactCarry>)>,
    /// Principal they pay on due bills that `MONTHLY_ON_BALANCE` counts by days.
    pub(super) by_days: i64,
    /// Principal they pay beyond the bills due by then, extra or on later bills (#359).
    pub(super) beyond: i64,
}

impl<'a, 'b> ScheduleState<'a, 'b> {
    pub(super) fn non_slice_credits_for(&self, b_list: &[ServicingBill]) -> Vec<i64> {
        non_slice_credits_for(b_list, &self.bill_gap_credits)
    }

    pub(super) fn code_before(&self, day: Ymd) -> Option<u8> {
        self.anchor_schedule.iter().rev().find(|&&(d, _)| d < day).map(|&(_, code)| code)
    }

    pub(super) fn p1_clamp_31st(&self, feb_day: u8) -> bool {
        match self.opening_parsed.as_ref() {
            None => us30_period_clamps_31st(self.start, self.p1_due, feb_day),
            Some(po) => po.op.current_period_clamp_31st.unwrap_or_else(|| match po.current_period_start {
                Some(ps) => us30_period_clamps_31st(ps, self.p1_due, feb_day),
                None => feb_day >= 30,
            }),
        }
    }

    pub(super) fn calc_pmt_equal(&self, bal: i64, rate_m: i64, terms: u32) -> i64 {
        let amort_p = (bal - self.balloon_cents).max(0);
        let base_pmt = periodic_level_payment_cents_exact(amort_p, rate_m, terms, self.input.payment_frequency);
        let balloon_int = if self.balloon_cents > 0 && rate_m > 0 {
            ((self.balloon_cents as f64) * (rate_m as f64) / 1_000_000.0 / self.input.payment_frequency.periods_per_year())
                .round() as i64
        } else {
            0
        };
        base_pmt + balloon_int
    }

    pub(super) fn payment_follows(&self, d: Ymd) -> bool {
        self.opening_parsed.as_ref().is_some_and(|po| {
            let carried = |c: &ServicingChange| {
                matches!(
                    c,
                    ServicingChange::Rate { effective_date, until: Some(_), .. }
                    if Ymd::parse(effective_date) == Some(d)
                )
            };
            (d < po.as_of || po.op.pending_changes.iter().any(carried))
                && self.rate_first_due_by_eff.get(&d).is_none_or(|&first| first <= po.as_of)
        })
    }

    pub(super) fn take_advance_payment(&mut self, up_to: Ymd, pmt: &mut i64) {
        let waiting = &mut self.advance_payments;
        while let Some(e) = waiting.first_entry().filter(|e| *e.key() <= up_to) {
            let (d, p) = e.remove_entry();
            if self.last_agreement.is_none_or(|(a, _)| d > a) {
                *pmt = p;
            }
        }
    }

    pub(super) fn skip_rule_of_pno(&self, period: u32) -> SkipInterestRule {
        self.skip_interest_rule_by_period
            .get(&period)
            .copied()
            .unwrap_or(SkipInterestRule::NextPayments)
    }

    pub(super) fn io_asks(&self, bi: usize, b_list: &[ServicingBill], io_flags: &[bool]) -> (i64, i64) {
        let own = &self.skipped_month_int;
        let off = &self.io_taken_off;
        let closed = &self.io_closed;
        let (mut asked, mut waiting) = (0i64, self.opening_next_bill_int);
        for (i, b) in b_list
            .iter()
            .enumerate()
            .take(bi.saturating_add(1))
            .skip(self.onboarding_unpaid_count)
        {
            let no = b.bill_no;
            asked = 0;
            if !io_flags.get(i).copied().unwrap_or(false) {
                waiting = 0;
            } else if self.skipped_set.contains(&no) {
                if matches!(self.skip_rule_of_pno(no), SkipInterestRule::NextBill | SkipInterestRule::NextPayments) {
                    waiting += own.get(i).copied().unwrap_or(0);
                }
            } else {
                let need = own.get(i).copied().unwrap_or(0) + waiting - off.get(&no).copied().unwrap_or(0);
                asked = need.max(0);
                waiting = if closed.contains(&no) { 0 } else { need.min(0) };
            }
        }
        (asked, waiting)
    }

    pub(super) fn io_take_off(&mut self, on: Ymd, cents: i64, due: bool, b_list: &mut [ServicingBill], bd_list: &[(Ymd, Ymd)]) {
        let mut left = cents;
        for (i, b) in b_list.iter_mut().enumerate() {
            if left <= 0 {
                break;
            }
            let is_io = i >= self.onboarding_unpaid_count && i < self.io_end;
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
                    *self.io_taken_off.entry(b.bill_no).or_insert(0) += take;
                    left -= take;
                }
            } else if !self.skipped_set.contains(&b.bill_no) {
                if is_io {
                    *self.io_taken_off.entry(b.bill_no).or_insert(0) += left;
                }
                break;
            }
        }
    }

    /// The regular payment of the bill due on `due`: a payment that starts with a later `firstDueDate` isn't in force yet (#294).
    fn regular_payment_on(&self, due: Ymd, current: i64) -> i64 {
        self.payments_until
            .iter()
            .find(|&&(first, _)| due < first)
            .map_or(current, |&(_, before)| before)
    }

    /// The bill dates as they were agreed on `day`: a `DUE_DATE` agreed later isn't known yet (#105, #111, #294).
    pub(super) fn bill_dates_known_on(&self, day: Ymd, bd_list: &[(Ymd, Ymd)]) -> Vec<(Ymd, Ymd)> {
        let known = self
            .due_dates_before
            .iter()
            .find(|(eff, _)| *eff > day)
            .map_or(&[][..], |(_, dates)| dates);
        let mut dates = bd_list.to_vec();
        for (i, d) in dates.iter_mut().enumerate() {
            if let Some(&due) = known.get(i).filter(|&&due| due > day && d.1 > day) {
                *d = (d.0.min(due), due);
            }
        }
        dates
    }

    /// Keep the balance a `RATE`/`TERM`/`PAYMENT` recalculation of this day would start from before the day's payments,
    /// when a bill is overdue: paying what is due does not change the new payment (ADR 0011, #313 Q D, #315).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn snapshot_recalc_balance_before_payments(
        &mut self,
        day: Ymd,
        live_recalc_idx: usize,
        real_principal: i64,
        unpaid_interest: i64,
        dsi_carry: Option<DsiExactCarry>,
        b_list: &[ServicingBill],
        bd_list: &[(Ymd, Ymd)],
    ) -> Result<(), String> {
        if self.recalc_day.is_some_and(|r| r.day == day) {
            return Ok(());
        }
        let Some(batch) = self.live_recalc_batches.get(live_recalc_idx) else {
            return Ok(());
        };
        let is_post_payment_recalc = batch.recalc_payment
            || batch.scra_reduction.is_some()
            || batch.first_due_override.is_some();
        if batch.ev_date != day || !is_post_payment_recalc {
            return Ok(());
        }
        let amortized = self.input.billing_model == BillingModel::Amortized;
        let has_strictly_overdue = b_list
            .iter()
            .zip(bd_list.iter())
            .any(|(b, &(_, d))| d < day && b.remaining_due_cents > 0);
        let has_due_today = b_list
            .iter()
            .zip(bd_list.iter())
            .any(|(b, &(_, d))| d == day && b.remaining_due_cents > 0);
        if !has_strictly_overdue && !has_due_today {
            return Ok(());
        }
        let first_fut_opt = if let Some(fd) = batch.first_due_override {
            bd_list.iter().position(|&(_, d)| d >= fd)
        } else {
            bd_list.iter().position(|&(_, d)| d > day)
        };
        let Some(first_fut) = first_fut_opt else {
            return Ok(());
        };
        let lr_buckets: Vec<&str> = if self.input.allocation_strategy == AllocationStrategy::CustomOrder
            && !self.input.custom_waterfall.is_empty()
        {
            self.input.custom_waterfall.iter().map(|s| s.as_str()).collect()
        } else {
            vec!["FEES", "INTEREST", "PRINCIPAL"]
        };
        let mut unpaid_due_billed_prin = 0i64;
        for (i, b) in b_list.iter().enumerate() {
            if bd_list[i].1 <= day && b.remaining_due_cents > 0 {
                let mut rem = b.remaining_due_cents;
                let mut f_rem = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                let mut i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                let mut p_rem = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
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
                    checked_add_i64(unpaid_due_billed_prin, p_paid, "unpaidDueBilledPrinCap")?;
            }
        }
        let paid_ahead_prin: i64 = b_list
            .iter()
            .zip(bd_list.iter())
            .filter(|(_, &(_, d))| d > day)
            .map(|(b, _)| b.paid_principal_cents)
            .fold(0i64, i64::saturating_add);
        let billed_before_first: i64 = b_list
            .iter()
            .zip(bd_list.iter())
            .take(first_fut)
            .filter(|(_, &(_, d))| d > day)
            .map(|(b, _)| b.scheduled_principal_cents)
            .fold(0i64, i64::saturating_add);
        // Interest added to principal that day, or a payment lowered by the interest saved: the new payment starts from the
        // real principal, paid or not (#114). `AMORTIZED` always starts from the schedule.
        let from_real = !amortized
            && (!has_strictly_overdue
                || !batch.recalc_payment
                || self.add_to_principal_events.iter().any(|e| e.eff == day));
        let bal = checked_sub_i64(
            checked_add_i64(
                checked_sub_i64(real_principal, unpaid_due_billed_prin, "recalcBalSnap")?,
                paid_ahead_prin,
                "recalcBalSnap",
            )?,
            billed_before_first,
            "recalcBalSnap",
        )?;
        let from_real_pre = if from_real {
            let open_due_ip_sum: i64 = b_list
                .iter()
                .zip(bd_list.iter())
                .filter(|(_, &(_, due))| due <= day)
                .map(|(b, _)| {
                    let fee_part = if self.input.fees_count_toward_delinquency {
                        (b.scheduled_fees_cents - b.paid_fees_cents).max(0)
                    } else {
                        0
                    };
                    (b.remaining_due_cents - fee_part).max(0)
                })
                .fold(0i64, i64::saturating_add);
            let open_billed_int: i64 = b_list
                .iter()
                .zip(bd_list.iter())
                .filter(|(b, &(_, due))| due <= day && b.remaining_due_cents > 0)
                .map(|(b, _)| (b.scheduled_interest_cents - b.paid_interest_cents).max(0))
                .fold(0i64, i64::saturating_add);
            Some((real_principal, unpaid_interest, open_due_ip_sum, open_billed_int, dsi_carry))
        } else {
            None
        };
        self.recalc_day = Some(RecalcDayPayments {
            day,
            bal: (!from_real).then_some(bal),
            from_real_pre,
            by_days: 0,
            beyond: 0,
        });
        Ok(())
    }

    /// Simulate allocating `b.remaining_due_cents` in the loan's waterfall order to find
    /// how much interest and principal remain unpaid on an open bill (ignoring unpaid fees
    /// that exceed `remaining_due_cents` when `feesCountTowardDelinquency` is `false`, #381 Point 16).
    fn open_bill_int_prin_to_pay(&self, b: &ServicingBill) -> (i64, i64) {
        let wf: Vec<&str> = if self.input.allocation_strategy == AllocationStrategy::CustomOrder
            && !self.input.custom_waterfall.is_empty()
        {
            self.input.custom_waterfall.iter().map(|s| s.as_str()).collect()
        } else {
            vec!["FEES", "INTEREST", "PRINCIPAL"]
        };
        let mut rem = b.remaining_due_cents.max(0);
        let mut f_rem = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
        let mut i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
        let mut p_rem = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
        let mut i_paid = 0i64;
        let mut p_paid = 0i64;
        for &bucket in &wf {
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
                    i_paid += pay;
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
        (i_paid, p_paid)
    }

    /// Snapshot pre-payment `(mod_prin, mod_open_int)` on a `MODIFY(pastDueBills: KEEP)` day
    /// when overdue/due bills are open so same-day payments of open bills do not shift the new plan.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn snapshot_modify_keep_before_payments(
        &mut self,
        day: Ymd,
        modify_idx: usize,
        real_principal: i64,
        unpaid_interest: i64,
        set_aside: i64,
        b_list: &[ServicingBill],
        bd_list: &[(Ymd, Ymd)],
        dc_list: &[i64],
        nb_list: &[i64],
        ae_list: &[i64],
        at_end_int_opt: Option<i64>,
    ) -> Result<(), String> {
        if self.modify_keep_day.is_some_and(|m| m.day == day) {
            return Ok(());
        }
        let Some(mv) = self.modify_events.get(modify_idx) else {
            return Ok(());
        };
        // #359: Interest the day's payments pay can't be forgiven any more: that plan starts from the balance after them,
        // or its last bill would ask for that interest on top.
        if mv.eff != day
            || mv.past_due_bills != ModifyPastDueBillsRule::Keep
            || mv.unpaid_interest == ModifyUnpaidInterestRule::Forgive
        {
            return Ok(());
        }
        let has_open_due = b_list
            .iter()
            .zip(bd_list.iter())
            .any(|(b, &(_, d))| d <= day && b.remaining_due_cents > 0);
        if !has_open_due {
            return Ok(());
        }
        let mut prin_c = real_principal;
        let mut ui_c = unpaid_interest;
        let mut _sa_c = set_aside;
        if !self.modify_settled[modify_idx] {
            let keep_len = bd_list.iter().take_while(|&&(_, d)| d <= mv.eff).count();
            if self.input.billing_model == BillingModel::Amortized {
                let (w_np, w_nb, w_ae) = if keep_len > 0 {
                    (
                        dc_list.get(keep_len - 1).copied().unwrap_or(0),
                        nb_list.get(keep_len - 1).copied().unwrap_or(0),
                        ae_list.get(keep_len - 1).copied().unwrap_or(0),
                    )
                } else {
                    (
                        self.opening_deferred_int,
                        self.opening_next_bill_int,
                        self.opening_at_end_int,
                    )
                };
                let waiting_sum = checked_add_i64(
                    checked_add_i64(w_np, w_nb, "modifyWaitingInt")?,
                    w_ae,
                    "modifyWaitingInt",
                )?;
                if waiting_sum > 0 {
                    ui_c = checked_add_i64(ui_c, waiting_sum, "modifyWaitingInt")?;
                }
            } else if let Some(ae) = at_end_int_opt {
                if ae > 0 {
                    ui_c = checked_add_i64(ui_c, ae, "modifyWaitingAtEnd")?;
                }
            }
            match mv.unpaid_interest {
                ModifyUnpaidInterestRule::Keep => {}
                ModifyUnpaidInterestRule::AddToPrincipal => {
                    let cap_i = ui_c.max(0);
                    if cap_i > 0 {
                        prin_c = checked_add_i64(prin_c, cap_i, "modifyCapitalizedPrincipal")?;
                        ui_c -= cap_i;
                    }
                }
                ModifyUnpaidInterestRule::Forgive => {
                    let forg_i = ui_c.max(0);
                    if forg_i > 0 {
                        ui_c -= forg_i;
                    }
                }
            }
            if mv.set_aside_cents > 0 {
                let sa_p = mv.set_aside_cents.min(prin_c);
                prin_c -= sa_p;
                _sa_c = checked_add_i64(_sa_c, sa_p, "modifySetAside")?;
                let rem_sa = mv.set_aside_cents - sa_p;
                if rem_sa > 0 && ui_c > 0 {
                    let sa_i = rem_sa.min(ui_c);
                    ui_c -= sa_i;
                }
            }
        }
        let eff_ui = if self.modify_settled[modify_idx] {
            self.modify_phase_a_unpaid_int[modify_idx].unwrap_or(ui_c)
        } else {
            ui_c
        };
        let (mut open_int, mut open_prin) = (0i64, 0i64);
        for (b, &(_, d)) in b_list.iter().zip(bd_list.iter()) {
            if d <= mv.eff && b.remaining_due_cents > 0 {
                let (bi, bp) = self.open_bill_int_prin_to_pay(b);
                open_int += bi;
                open_prin += bp;
            }
        }
        if self.input.billing_model != BillingModel::Amortized {
            let open = open_int + open_prin;
            open_int = open.min(eff_ui.max(0));
            open_prin = open - open_int;
        } else {
            open_int = 0;
        }
        self.modify_keep_day = Some(ModifyKeepDaySnapshot {
            day,
            mod_prin: (prin_c - open_prin).max(0),
            mod_open_int: (eff_ui - open_int).max(0),
        });
        Ok(())
    }

    /// Principal a payment of `day` paid beyond the bills lowers the payment a recalculation of that day sets.
    /// A refund gives it back (below zero).
    pub(super) fn principal_beyond_bills(&mut self, day: Ymd, cents: i64) {
        if let Some(bal) = self.recalc_day.as_mut().filter(|r| r.day == day).and_then(|r| r.bal.as_mut()) {
            *bal = bal.saturating_sub(cents);
        }
        if self.input.billing_model == BillingModel::Amortized {
            if let Some(mk) = self.modify_keep_day.as_mut().filter(|m| m.day == day) {
                mk.mod_prin = mk.mod_prin.saturating_sub(cents);
            }
        }
    }

    /// `MONTHLY_ON_BALANCE`: a payment of `day` that paid the next bill early had its month charged in full. The plan a `MODIFY` of that
    /// day makes charges no month twice, so the interest charged ahead goes into it. Below zero when a refund takes it back (#360).
    pub(super) fn charged_ahead_on(&mut self, day: Ymd, interest: i64) {
        if let Some(mk) = self.modify_keep_day.as_mut().filter(|m| m.day == day) {
            mk.mod_open_int = mk.mod_open_int.saturating_add(interest);
        }
    }

    /// `DAILY_SIMPLE_INTEREST` and `MONTHLY_ON_BALANCE`: what a payment of `day` paid beyond the bills due by then, also when it paid
    /// later bills early. A plan that starts from the real balance before the day's payments, and a `MODIFY` that keeps the bills
    /// past due, start lower by it (ADR 0011, #359). `on_due` is the interest and principal it paid on the bills due by then.
    /// A refund gives it back (`sign` -1).
    pub(super) fn paid_beyond_due_bills(&mut self, day: Ymd, interest: i64, principal: i64, on_due: (i64, i64), sign: i64) {
        let beyond = interest
            .saturating_add(principal)
            .saturating_sub(on_due.0.saturating_add(on_due.1))
            .max(0);
        let prin = principal.saturating_sub(on_due.1).clamp(0, beyond);
        let int = beyond.saturating_sub(prin);
        let s_prin = sign.saturating_mul(prin);
        let s_int = sign.saturating_mul(int);
        if let Some(r) = self.recalc_day.as_mut().filter(|r| r.day == day) {
            r.beyond = r.beyond.saturating_add(s_prin);
            if let Some(pre) = r.from_real_pre.as_mut() {
                pre.0 = pre.0.saturating_sub(s_prin);
                pre.1 = pre.1.saturating_sub(s_int);
            }
        }
        if let Some(mk) = self.modify_keep_day.as_mut().filter(|m| m.day == day) {
            let from_int = if sign > 0 { int.min(mk.mod_open_int) } else { int };
            let s_from_int = sign.saturating_mul(from_int);
            mk.mod_open_int = mk.mod_open_int.saturating_sub(s_from_int);
            mk.mod_prin = mk.mod_prin.saturating_sub(s_prin.saturating_add(s_int.saturating_sub(s_from_int)));
        }
    }

    /// `MONTHLY_ON_BALANCE`: principal a payment of `day` paid on due bills, when the month counts it by days. Its
    /// interest until `day` is late interest: it stays on the last bill too.
    pub(super) fn catch_up_counted_by_days(&mut self, day: Ymd, cents: i64) {
        if let Some(r) = self.recalc_day.as_mut().filter(|r| r.day == day) {
            r.by_days = r.by_days.saturating_add(cents);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_tail_bills(&mut self, ev_date: Ymd,
                          first_fut: usize,
                          known_len: usize,
                          recalc_bal: i64,
                          ledger: Option<(Ymd, i64, i64)>,
                          open_override: Option<(i64, i64)>,
                          cap_to_billed_int: bool,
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
                          io_flags: &[bool]) -> Result<(i64, i64), String> {
        if first_fut >= b_list.len() || (trial && first_fut >= known_len) {
            return Ok((0, recalc_bal));
        }
        let mut sim_bal = recalc_bal;
        let mut sim_sa = cur_set_aside;
        let mut cur_pmt = base_pmt;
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
                    (self.opening_charged_through.unwrap_or(self.schedule_start), self.opening_deferred_int)
                };
                // The first bill of a new agreement (`MODIFY`) starts on the agreement day. The days before it are already in the
                // interest carried to it, so its own days must not start at the last due date again.
                let own_start = Ymd::parse(&b_list[first_fut].period_start).unwrap_or(prev_due);
                let from = if own_start > prev_due && own_start < bd_list[first_fut].1 { own_start } else { prev_due };
                (from, carried, first_fut)
            }
        };
        let at_period_boundary =
            ledger.is_some_and(|(d, _, _)| first_idx > 0 && bd_list[first_idx - 1].1 == d);
        let mut sim_carry = if ledger.is_some()
            && !at_period_boundary
            && self.input.billing_model == BillingModel::DailySimpleInterest
        {
            initial_carry
        } else {
            None
        };
        let last_idx = if trial { known_len - 1 } else { b_list.len() - 1 };
        let rates: &[(Ymd, i64)] = if trial { rates_known } else { self.rate_overrides_m };
        let agreed = |period: u32| {
            !trial || self.skip_agreed_on.get(&period).is_none_or(|&d| d <= ev_date)
        };
        // Read waiting `AT_END` and `NEXT_BILL` interest strictly from the parallel carry vectors (#117)
        // to avoid double-counting across consecutive tail rebuilds!
        let mut sim_end: i64 = match ledger {
            Some((_, _, waiting)) => waiting,
            None if first_idx > 0 => ae_list.get(first_idx - 1).copied().unwrap_or(0),
            None => self.opening_at_end_int,
        };
        let mut sim_next: i64 = if first_idx > 0 {
            nb_list.get(first_idx - 1).copied().unwrap_or(0)
        } else {
            self.opening_next_bill_int
        };
        if let Some((d, _, _)) = ledger {
            sim_next = sim_next.min(sim_deferred.max(0));
            sim_deferred -= sim_next;
            let (open_raw, open_billed_int) = open_override.unwrap_or_else(|| {
                let raw: i64 = b_list
                    .iter()
                    .zip(bd_list.iter())
                    .filter(|(_, &(_, due))| due <= d)
                    .map(|(b, _)| {
                        let fee_part = if self.input.fees_count_toward_delinquency {
                            (b.scheduled_fees_cents - b.paid_fees_cents).max(0)
                        } else {
                            0
                        };
                        (b.remaining_due_cents - fee_part).max(0)
                    })
                    .sum();
                let bi: i64 = b_list
                    .iter()
                    .zip(bd_list.iter())
                    .filter(|(b, &(_, due))| due <= d && b.remaining_due_cents > 0)
                    .map(|(b, _)| (b.scheduled_interest_cents - b.paid_interest_cents).max(0))
                    .sum();
                (raw, bi)
            });
            let to_int = if cap_to_billed_int {
                open_raw.min(sim_deferred.max(0)).min(open_billed_int)
            } else {
                open_raw.min(sim_deferred.max(0))
            };
            sim_deferred -= to_int;
            sim_bal = (sim_bal - (open_raw - to_int)).max(0);
        }

        let mut bm_idx = bal_mods_applied;
        let bal_applied_cutoff = sim_prev_due;
        // #194: The day of an advance that still has to set the payment.
        let mut advance_day: Option<Ymd> = None;
        let mut set_by_advance = false;
        if !trial {
            while bm_idx < self.bal_mods_as_of_snapshot.len()
                && self.bal_mods_as_of_snapshot[bm_idx].0 <= sim_prev_due
            {
                let (md, amt) = self.bal_mods_as_of_snapshot[bm_idx];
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
            let anchor_d = pa_list.get(idx).copied().unwrap_or(self.effective_first_anchor);
            let period_freq = self.period_freqs
                .get(idx)
                .copied()
                .unwrap_or(self.active_freq);
            let period_ppy = period_freq.periods_per_year_u32();
            let pf_use_anchor = matches!(
                period_freq,
                PaymentFrequency::Monthly | PaymentFrequency::SemiMonthly
            ) || self.input.convention == DayCountConvention::ActualActualIcma;
            let anchor_d_opt = if self.input.convention == DayCountConvention::Thirty360Us {
                if !pf_use_anchor {
                    Some(encode_us30_anchor(0, anchor_d >= 30))
                } else if idx == self.onboarding_unpaid_count {
                    Some(encode_us30_anchor(anchor_d, self.p1_clamp_31st(anchor_d)))
                } else if idx > self.onboarding_unpaid_count {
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
            let is_skipped = self.skipped_set.contains(&period) && idx < last_idx && agreed(period);
            let is_io = io_flags.get(idx).copied().unwrap_or(false) && idx < last_idx;
            let paid_ahead = idx < first_fut
                || (!rebuild_paid_future
                    && (b_list[idx].total_paid_cents > 0
                        || (b_list[idx].remaining_due_cents == 0
                            && b_list[idx].reopened.is_some_and(|r| r.settled_cents < 0))));
            if idx >= first_fut && !start_bal_captured && (!paid_ahead || ledger.is_some()) {
                start_bal = sim_bal;
                start_bal_captured = true;
            }
            if paid_ahead && ledger.is_none() {
                // Already had cash applied or precedes `first_fut` in AMORTIZED/behind mode: keep intact.
                if !trial {
                    while bm_idx < self.bal_mods_as_of_snapshot.len()
                        && self.bal_mods_as_of_snapshot[bm_idx].0 <= due
                    {
                        let (md, amt) = self.bal_mods_as_of_snapshot[bm_idx];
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
                while bm_idx < self.bal_mods_as_of_snapshot.len()
                    && (self.bal_mods_as_of_snapshot[bm_idx].0 < due
                        || (idx == last_idx && self.bal_mods_as_of_snapshot[bm_idx].0 == due))
                {
                    let (md, amt) = self.bal_mods_as_of_snapshot[bm_idx];
                    bm_idx += 1;
                    mod_delta = checked_add_i64(mod_delta, amt, "recalcBalMod")?;
                    period_mods.push((md, amt));
                }
            }
            // Exact-date principal moves (`SET_ASIDE`, `ADD_TO_PRINCIPAL`) already reflected in `opening_before_mod` (#114).
            let mut moved_in_period: Vec<(Ymd, i64)> = self.principal_moves
                .iter()
                .copied()
                .filter(|&(d, _)| d > p_start && d < due)
                .collect();
            if self.input.billing_model == BillingModel::Amortized {
                // So are the advances and reductions applied before this rebuild.
                moved_in_period.extend(
                    self.bal_mods_as_of_snapshot[..bal_mods_applied]
                        .iter()
                        .copied()
                        .filter(|&(d, _)| d > p_start && d < due),
                );
                moved_in_period.sort_by_key(|&(d, _)| d);
            }

            let p_accrued = if (sim_bal <= 0 && mod_delta <= 0 && moved_in_period.is_empty()) || due <= p_start {
                0
            } else if self.input.billing_model == BillingModel::MonthlyOnBalance {
                let (has_mid_split, eff_mob_base, eff_mob_rates) = if trial {
                    if self.mob_period_by_days_sched {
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
                            .unwrap_or(self.effective_base_rate_m);
                        (!tr.is_empty(), base, tr)
                    } else {
                        mob_period_rate_plan(
                            self.rate_timeline,
                            rates,
                            self.effective_base_rate_m,
                            p_start,
                            due,
                            false,
                            Some(ev_date),
                        )
                    }
                } else {
                    mob_period_rate_plan(
                        self.rate_timeline,
                        rates,
                        self.effective_base_rate_m,
                        p_start,
                        due,
                        self.mob_period_by_days_sched,
                        None,
                    )
                };
                let is_whole_std = period_freq.is_whole_period(
                    p_start,
                    due,
                    anchor_d,
                    self.period_sm_pairs.get(idx).copied().unwrap_or(self.sm_pair),
                );
                // A new agreement cut this period in two: the part from the agreement day on is counted by its days.
                let cut_by_agreement = self.mob_forced_by_days.contains(&b_list[idx].bill_no);
                let wps_tail = mob_whole_period_share_at(
                    p_start,
                    due,
                    p_start,
                    due,
                    period_freq,
                    anchor_d,
                    self.period_sm_pairs.get(idx).copied().unwrap_or(self.sm_pair),
                    cut_by_agreement,
                    self.rate_timeline.has_suspension_in_cutoff(p_start, due, if trial { Some(ev_date) } else { None }),
                    !self.mob_period_by_days_sched && self.mob_extra_by_days_sched,
                );
                if !moved_in_period.is_empty() || (!period_mods.is_empty() && self.mob_extra_by_days_sched) {
                    let moved_sum: i64 = moved_in_period.iter().map(|m| m.1).sum();
                    let mut all_segs: Vec<(Ymd, i64)> = moved_in_period.clone();
                    if self.mob_extra_by_days_sched {
                        all_segs.extend(period_mods.iter().copied());
                        all_segs.sort_by_key(|&(d, _)| d);
                    }
                    let extra_mod_at_start: i64 = if !self.mob_extra_by_days_sched { mod_delta } else { 0 };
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
                                self.input.convention,
                                self.input.rounding_mode,
                                anchor_d_opt,
                                &self.anchor_schedule,
                                period_ppy,
                                wps_tail,
                                None,
                                None,
                            )?;
                            acc_tot = checked_add_i64(acc_tot, seg_i, "recalcMobSegInt")?;
                        }
                        // The next stretch starts on this day, also when nothing bore interest before it.
                        seg_cur = seg_cur.max(md);
                        seg_bal = checked_add_i64(seg_bal, amt, "recalcMobSegBal")?.max(0);
                    }
                    if due > seg_cur && seg_bal > 0 {
                        let (tail_i, _) = mob_accrue_across_rates_and_anchors(
                            seg_bal,
                            seg_cur,
                            due,
                            eff_mob_base,
                            &eff_mob_rates,
                            self.input.convention,
                            self.input.rounding_mode,
                            anchor_d_opt,
                            &self.anchor_schedule,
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
                    } else if has_mid_split || ((self.mob_period_by_days_sched || cut_by_agreement) && !is_whole_std) {
                        mob_accrue_across_rates_and_anchors(
                            bal_at_due,
                            p_start,
                            due,
                            eff_mob_base,
                            &eff_mob_rates,
                            self.input.convention,
                            self.input.rounding_mode,
                            anchor_d_opt,
                            &self.anchor_schedule,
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
                        i128_to_i64_checked(round_rational(num, den, self.input.rounding_mode), "recalcMobInt")?
                    }
                }
            } else {
                let split_opt = if self.input.billing_model == BillingModel::Amortized
                    && idx == self.onboarding_unpaid_count
                {
                    self.opening_parsed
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
                let use_wbp_tail = self.input.billing_model == BillingModel::DailySimpleInterest
                    && self.input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod;
                let mut wbp_tail_state = if use_wbp_tail {
                    sim_carry
                        .take()
                        .map(WithinBillingPeriodAccrual::from_carry)
                        .unwrap_or_else(WithinBillingPeriodAccrual::new)
                } else {
                    WithinBillingPeriodAccrual::new()
                };
                let wbp_due_slice = [due];
                if period_mods.is_empty() && moved_in_period.is_empty() && split_opt.is_none() {
                    if use_wbp_tail {
                        accrue_within_billing_period(
                            sim_bal,
                            p_start,
                            due,
                            self.effective_base_rate_m,
                            rates,
                            self.input.convention,
                            self.input.rounding_mode,
                            anchor_d,
                            &self.anchor_schedule,
                            period_ppy,
                            &wbp_due_slice,
                            &mut wbp_tail_state,
                            None,
                            None,
                        )?
                        .0
                    } else {
                        accrue_across_rates_and_anchors_with_carry(
                            sim_bal,
                            p_start,
                            due,
                            self.effective_base_rate_m,
                            rates,
                            self.input.convention,
                            self.input.rounding_mode,
                            anchor_d_opt,
                            &self.anchor_schedule,
                            period_ppy,
                            sim_carry.take(),
                            None,
                            None,
                        )?
                        .0
                    }
                } else {
                    let moved_sum: i64 = moved_in_period.iter().map(|m| m.1).sum();
                    // What the later bills held when the period began: no more than the last due bill left over.
                    let most_at_start = if self.taken_off_due_bills && idx == first_fut && idx > 0 {
                        b_list[idx - 1].closing_balance_cents.max(0)
                    } else {
                        i64::MAX
                    };
                    let mut all_segs: Vec<(Ymd, i64)> = moved_in_period;
                    all_segs.extend(period_mods.iter().copied());
                    all_segs.sort_by_key(|&(d, _)| d);
                    let (mut seg_bal, mut seg_cur, mut acc_tot) =
                        if let Some((sd, pre_int, sp_opt)) = split_opt {
                            let sb0 = sp_opt.unwrap_or_else(|| (opening_before_mod - moved_sum).max(0));
                            all_segs.retain(|&(d, _)| d >= sd);
                            (sb0, sd, pre_int)
                        } else {
                            ((opening_before_mod - moved_sum).max(0).min(most_at_start), p_start, 0i64)
                        };
                    for (md, amt) in all_segs {
                        if md > seg_cur && seg_bal > 0 {
                            let seg_i = if use_wbp_tail {
                                accrue_within_billing_period(
                                    seg_bal,
                                    seg_cur,
                                    md,
                                    self.effective_base_rate_m,
                                    rates,
                                    self.input.convention,
                                    self.input.rounding_mode,
                                    anchor_d,
                                    &self.anchor_schedule,
                                    period_ppy,
                                    &wbp_due_slice,
                                    &mut wbp_tail_state,
                                    None,
                                    None,
                                )?
                                .0
                            } else {
                                accrue_across_rates_and_anchors_with_carry(
                                    seg_bal,
                                    seg_cur,
                                    md,
                                    self.effective_base_rate_m,
                                    rates,
                                    self.input.convention,
                                    self.input.rounding_mode,
                                    anchor_d_opt,
                                    &self.anchor_schedule,
                                    period_ppy,
                                    sim_carry.take(),
                                    None,
                                    None,
                                )?
                                .0
                            };
                            acc_tot = checked_add_i64(acc_tot, seg_i, "recalcModSegInt")?;
                        }
                        seg_cur = seg_cur.max(md);
                        seg_bal = checked_add_i64(seg_bal, amt, "recalcModSegBal")?.max(0);
                    }
                    if due > seg_cur && seg_bal > 0 {
                        let tail_i = if use_wbp_tail {
                            accrue_within_billing_period(
                                seg_bal,
                                seg_cur,
                                due,
                                self.effective_base_rate_m,
                                rates,
                                self.input.convention,
                                self.input.rounding_mode,
                                anchor_d,
                                &self.anchor_schedule,
                                period_ppy,
                                &wbp_due_slice,
                                &mut wbp_tail_state,
                                None,
                                None,
                            )?
                            .0
                        } else {
                            accrue_across_rates_and_anchors_with_carry(
                                seg_bal,
                                seg_cur,
                                due,
                                self.effective_base_rate_m,
                                rates,
                                self.input.convention,
                                self.input.rounding_mode,
                                anchor_d_opt,
                                &self.anchor_schedule,
                                period_ppy,
                                sim_carry.take(),
                                None,
                                None,
                            )?
                            .0
                        };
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
                if !trial && self.input.contract_payment_cents.is_none() && idx < last_idx {
                    let added_after = self.added_on.iter().filter(|&&d| d > md).count();
                    let known = b_list.len().saturating_sub(added_after);
                    if known > idx {
                        let rem_after_mod = (idx..known)
                            .filter(|&k| {
                                let no = b_list[k].bill_no;
                                k + 1 == known
                                    || (b_list[k].total_paid_cents == 0
                                        && !io_flags.get(k).copied().unwrap_or(false)
                                        && !(self.skipped_set.contains(&no)
                                            && self.skip_agreed_on.get(&no).is_none_or(|&d| d <= md)))
                            })
                            .count() as u32;
                        let r_mod = self.rate_timeline.contract_rate_at(md).0;
                        if sim_bal > 0 && rem_after_mod > 0 {
                            let cur_freq = self.active_freq;
                            let bd_md = self.bill_dates_known_on(md, bd_list);
                            let first = (idx..known)
                                .find(|&k| {
                                    let no = b_list[k].bill_no;
                                    k + 1 == known
                                        || (b_list[k].total_paid_cents == 0
                                            && !io_flags.get(k).copied().unwrap_or(false)
                                            && !(self.skipped_set.contains(&no)
                                                && self.skip_agreed_on.get(&no).is_none_or(|&d| d <= md)))
                                })
                                .unwrap_or(idx);
                            let skipped = (first..known)
                                .filter(|&k| {
                                    let no = b_list[k].bill_no;
                                    k + 1 < known
                                        && self.skipped_set.contains(&no)
                                        && self.skip_agreed_on.get(&no).is_none_or(|&d| d <= md)
                                })
                                .count();
                            let rem_dates: Vec<Ymd> = bd_md[first..known].iter().map(|&(_, d)| d).collect();
                            let first_start = if first > idx { bd_md[first - 1].1 } else { p_start };
                            cur_pmt = if self.use_real_dates_solver && skipped == 0 && !rem_dates.is_empty() {
                                solve_level_payment_on_dates(
                                    sim_bal,
                                    r_mod,
                                    first_start,
                                    &rem_dates,
                                    self.input.convention,
                                    anchor_d_opt,
                                    period_ppy,
                                    self.balloon_cents,
                                )
                            } else {
                                let amort_p = (sim_bal - self.balloon_cents).max(0);
                                let base_p = periodic_level_payment_cents_exact(amort_p, r_mod, rem_after_mod, cur_freq);
                                let bal_i = if self.balloon_cents > 0 && r_mod > 0 {
                                    ((self.balloon_cents as f64) * (r_mod as f64) / 1_000_000.0 / cur_freq.periods_per_year())
                                        .round() as i64
                                } else {
                                    0
                                };
                                base_p.saturating_add(bal_i)
                            };
                            set_by_advance = true;
                            self.advance_payments.insert(md, cur_pmt);
                        }
                    }
                }
            }

            if paid_ahead {
                // In PER_PAYMENT DSI, a bill with $0 remaining (paid early or cleared by RE_AGE)
                // triggers no payment on `due`, so accrual MUST stay unsplit across `due` (#98).
                if b_list[idx].remaining_due_cents == 0
                    && !is_skipped
                    && self.input.billing_model == BillingModel::DailySimpleInterest
                    && self.input.interest_rounding_rule == DsiInterestRoundingRule::PerPayment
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
                            self.opening_deferred_int
                        };
                        let raw_stub = (sim_deferred - prior_deferred).max(0);
                        // #203: After a MODIFY hand-over, pre-MODIFY kept interest in opening.unpaidInterestCents
                        // is NOT part of the skipped open period.
                        if idx == 0 {
                            if let Some(po) = self.opening_parsed.as_ref() {
                                if let Some(cur_own) = po.op.current_period_unpaid_interest_cents {
                                    raw_stub.min(cur_own)
                                } else if self.input.billing_model == BillingModel::MonthlyOnBalance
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
                        if let Some(kept) = self.skipped_month_int.get_mut(idx) {
                            *kept = skip_int;
                        }
                    }
                    match self.skip_rule_of_pno(period) {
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
            for (_, c_eff, fd, ld, p_cents) in self.dated_payment_changes {
                if due >= *c_eff
                    && self.last_agreement.is_none_or(|(a, _)| *c_eff > a)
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
                        self.opening_deferred_int
                    };
                    let raw_stub = (sim_deferred - prior_deferred).max(0);
                    // #203: After a MODIFY hand-over, pre-MODIFY kept interest in opening.unpaidInterestCents
                    // is NOT part of the skipped open period.
                    if idx == 0 {
                        if let Some(po) = self.opening_parsed.as_ref() {
                            if let Some(cur_own) = po.op.current_period_unpaid_interest_cents {
                                raw_stub.min(cur_own)
                            } else if self.input.billing_model == BillingModel::MonthlyOnBalance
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
                    if let Some(kept) = self.skipped_month_int.get_mut(idx) {
                        *kept = skip_int;
                    }
                }
                match self.skip_rule_of_pno(period) {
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
                    let regular = if set_by_advance {
                        cur_pmt
                    } else {
                        self.regular_payment_on(due, cur_pmt)
                    };
                    let target_base = if let Some(ov_p) =
                        dated_pmt_ov.or_else(|| {
                            self.pay_override_map
                                .get(&period)
                                .copied()
                                .filter(|_| self.last_agreement.is_none_or(|(_, kept)| period as usize <= kept))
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
                                self.input.convention,
                                self.input.rounding_mode,
                                anchor_d_opt,
                                self.ppy_u32,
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
                                self.input.convention,
                                self.input.rounding_mode,
                                anchor_d_opt,
                                self.ppy_u32,
                            )?
                        } else {
                            0
                        };
                        let saved = (old_i - new_i).max(0);
                        (regular - saved).max(0)
                    } else {
                        regular
                    };
                    let target = checked_add_i64(target_base, on_top, "recalcTargetPayment")?;
                    let ib = tot_i.min(target);
                    sim_deferred = tot_i - ib;
                    let max_non_balloon = (sim_bal - self.balloon_cents).max(0);
                    let p_ib = (target - ib).min(max_non_balloon);
                    let p_sa = if sim_bal - p_ib == 0 && self.balloon_cents == 0 && sim_sa > 0 {
                        (target - ib - p_ib).max(0).min(sim_sa)
                    } else {
                        0
                    };
                    sim_sa -= p_sa;
                    // The bill that pays the last of the principal also takes waiting `AT_END` interest, up to the payment (#128).
                    let ib_end = if sim_bal == p_ib && self.balloon_cents == 0 && sim_sa == 0 {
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
                let td = if self.input.fees_count_toward_delinquency {
                    checked_add_i64(inst_due, b_list[idx].scheduled_fees_cents, "recalcTotalDue")?
                } else {
                    inst_due
                };
                let kept_covered = b_list[idx]
                    .reopened
                    .map_or(0, |r| (-r.settled_cents).max(0));
                let actual_paid_for_due = if self.input.fees_count_toward_delinquency {
                    b_list[idx].total_paid_cents
                } else {
                    b_list[idx].paid_interest_cents + b_list[idx].paid_principal_cents
                };
                let paid_for_due = actual_paid_for_due.saturating_add(kept_covered);
                if kept_covered > 0
                    && b_list[idx].total_paid_cents == 0
                    && b_list[idx].total_due_cents < td
                    && idx < last_idx
                {
                    // #298.5: Reopened bill already had kept refund money deducted from its totalDueCents;
                    // preserve it intact so paid + remaining == totalDue and sim_bal matches the bill.
                    sim_bal = (sim_bal - b_list[idx].scheduled_principal_cents).max(0);
                    sim_prev_due = due;
                    continue;
                }
                if rebuild_paid_future
                    && !self.reclass_paid_ahead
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
                let eff_r = self.rate_timeline.effective_rate_at(p_start);
                b_list[idx].annual_rate_bps = (eff_r + 50) / 100;
                b_list[idx].annual_rate_pct = (eff_r as f64) / 10_000.0;
                b_list[idx].opening_balance_cents = opening_before_mod;
                if mod_delta != 0 || due > bal_applied_cutoff {
                    b_list[idx].balance_mod_cents = mod_delta;
                }
                b_list[idx].scheduled_interest_cents = si;
                b_list[idx].scheduled_principal_cents = sp;
                b_list[idx].total_due_cents = td;
                b_list[idx].remaining_due_cents = (td - actual_paid_for_due).max(0);
                b_list[idx].closing_balance_cents = closing;
                self.bill_period_accrued_by_due.insert(due, p_accrued);
                dc_list[idx] = sim_deferred;
                nb_list[idx] = sim_next;
                ae_list[idx] = sim_end;
            }
            sim_bal = closing;
            sim_prev_due = due;
            last_bill_core = inst_due - on_top - sa_on_last;
        }
        Ok((last_bill_core - self.balloon_cents, start_bal))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_one_recalc_batch(&mut self, batch: LiveRecalcBatch,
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
                                  io_flags: &[bool]) -> Result<(), String> {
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
                self.opening_charged_through.unwrap_or(self.schedule_start)
            };
            {
                let pm = &mut self.principal_moves;
                let apa = &mut self.amort_paid_ahead;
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
                || self.add_to_principal_events.iter().any(|e| e.eff == ev_date);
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
            let lr_buckets: Vec<&str> = if self.input.allocation_strategy == AllocationStrategy::CustomOrder
                && !self.input.custom_waterfall.is_empty()
            {
                self.input.custom_waterfall.iter().map(|s| s.as_str()).collect()
            } else {
                vec!["FEES", "INTEREST", "PRINCIPAL"]
            };
            let is_post_payment_recalc = batch.recalc_payment
                || batch.scra_reduction.is_some()
                || batch.first_due_override.is_some();
            // Restore strict causality: only strictly future recalcs use closing snapshot extras (#313 Point 12).
            let use_future_snap_extras = ledger.is_none() && ev_date > self.snapshot;
            let mut fee_left = if use_future_snap_extras {
                ctx.future_unpaid_dated_fees
            } else {
                0
            };
            let mut open_int_left =
                if use_future_snap_extras && lr_buckets.contains(&"INTEREST") {
                    ctx.future_opening_int
                } else {
                    0
                };
            let mut int_credit_left = if use_future_snap_extras {
                ctx.future_int_credit
            } else {
                0
            };
            let lr_fees_first = lr_buckets.first() == Some(&"FEES");
            let lr_fees_before_prin = lr_buckets
                .iter()
                .position(|&b| b == "FEES")
                .is_some_and(|fp| {
                    lr_buckets
                        .iter()
                        .position(|&b| b == "PRINCIPAL")
                        .is_none_or(|pp| fp < pp)
                });
            let lr_has_fees = lr_buckets.contains(&"FEES");
            let mut unpaid_due_billed_prin = 0i64;
            for (i, b) in b_list.iter().enumerate() {
                if bd_list[i].1 <= ev_date && b.remaining_due_cents > 0 {
                    // Bills due on `ev_date` itself keep open dated fees / opening interest / credits on the final bill (#381 Point 5, ADR 0011).
                    let apply_extras = bd_list[i].1 < ev_date;
                    let mut rem = b.remaining_due_cents;
                    if apply_extras && lr_fees_first {
                        let pf_dated = rem.min(fee_left);
                        rem -= pf_dated;
                        fee_left -= pf_dated;
                    }
                    if apply_extras {
                        let pi_open = rem.min(open_int_left);
                        rem -= pi_open;
                        open_int_left -= pi_open;
                    }
                    let mut f_rem = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                    let mut i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                    let mut p_rem = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                    if apply_extras && int_credit_left > 0 {
                        let cr = int_credit_left.min(i_rem);
                        i_rem -= cr;
                        p_rem = checked_add_i64(p_rem, cr, "recalcIntCreditPrin")?;
                        int_credit_left -= cr;
                    }
                    let mut p_paid = 0i64;
                    for &bucket in &lr_buckets {
                        match bucket {
                            "FEES" => {
                                if apply_extras && !lr_fees_first && lr_fees_before_prin {
                                    let pf_d = rem.min(fee_left);
                                    rem -= pf_d;
                                    fee_left -= pf_d;
                                }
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
                    if apply_extras && !lr_fees_first && !lr_fees_before_prin && rem > 0 && lr_has_fees {
                        let pf_d = rem.min(fee_left);
                        fee_left -= pf_d;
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
                let left = ctx.real_principal - unpaid_due_billed_prin + paid_ahead_prin - billed_before_first;
                // Below zero: some of what was set aside or forgiven was on due bills, not on the later ones.
                self.taken_off_due_bills = self.input.billing_model == BillingModel::Amortized && left < 0;
                left.max(0)
            };
            // A bill was overdue when the day's payments came in: the new payment is the one without them, lowered by the
            // principal they paid beyond the bills (ADR 0011, #313 Q D, #315). Late interest, unpaid fees and open interest
            // credits stay on the last bill, as when nothing is paid that day.
            let mut real_start = None;
            let (mut ledger, mut recalc_bal, open_override, effective_carry) = match self.recalc_day.filter(|r| r.day == ev_date && is_post_payment_recalc) {
                Some(r) => {
                    if r.by_days != 0 {
                        let moves = &mut self.principal_moves;
                        let of_day = moves
                            .iter()
                            .filter(|m| m.0 == r.day)
                            .map(|m| m.1)
                            .fold(r.by_days, i64::saturating_add);
                        moves.retain(|m| m.0 != r.day);
                        moves.push((r.day, of_day));
                        moves.sort_by_key(|m| m.0);
                    }
                    if let Some((pre_p, pre_ui, pre_open_ip, pre_open_int, pre_carry)) = r.from_real_pre {
                        (
                            ledger.map(|(d, _, w)| (d, pre_ui, w)),
                            pre_p.max(0),
                            Some((pre_open_ip, pre_open_int)),
                            pre_carry,
                        )
                    } else {
                        match r.bal {
                            Some(bal) => {
                                real_start = ledger.filter(|_| r.beyond > 0).map(|l| (Some(l), recalc_bal));
                                (None, bal.max(0), None, ctx.dsi_carry)
                            }
                            None => (ledger, recalc_bal, None, ctx.dsi_carry),
                        }
                    }
                }
                None => (ledger, recalc_bal, None, ctx.dsi_carry),
            };
            let cap_to_billed_int = !batch.recalc_payment
                && batch.scra_reduction.is_none()
                && !self.add_to_principal_events.iter().any(|e| e.eff == ev_date);
            {
                let arm = &mut self.amort_refund_moves;
                if self.input.billing_model == BillingModel::Amortized && ledger.is_none() && !arm.is_empty() {
                    let p_start_fut = if first_fut > 0 {
                        bd_list[first_fut - 1].1
                    } else {
                        self.opening_charged_through.unwrap_or(self.schedule_start)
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
                self.principal_moves.append(arm);
            }
            // Use only bills/skips/rates known on `ev_date` during the trial solve (#105, #111).
            let added_after = self.added_on.iter().filter(|&&d| d > ev_date).count();
            let known_len = b_list.len().saturating_sub(added_after);
            let full_indices: Vec<usize> = (first_fut..known_len)
                .filter(|&i| {
                    let b = &b_list[i];
                    let last = i + 1 == known_len;
                    (rebuild_paid_future || b.total_paid_cents == 0)
                        && (last || !io_flags.get(i).copied().unwrap_or(false))
                        && (last
                            || !self.skipped_set.contains(&b.bill_no)
                            || self.skip_agreed_on.get(&b.bill_no).is_some_and(|&d| d > ev_date))
                })
                .collect();
            let rem_terms = full_indices.len() as u32;
            let rate_now_contract = self.rate_timeline.contract_rate_at(ev_date).0;
            let rate_now_eff = self.rate_timeline.effective_rate_at(ev_date);
            let mut rates_known: Vec<(Ymd, i64)> = self.rate_overrides_m
                .iter()
                .copied()
                .filter(|&(d, _)| d < ev_date)
                .collect();
            rates_known.push((ev_date, rate_now_eff));

            // Earlier open-ended PAYMENT changes end when a later RECALCULATE sets a new payment (#111).
            let replaced_pmts: Vec<Ymd> = self.live_recalc_batches[..applied_count]
                .iter()
                .filter(|b| b.recalc_payment)
                .map(|b| b.ev_date)
                .collect();
            // Preserve an active SCRA reduction across subsequent non-recalc tail rebuilds (#112/#114).
            let reduction = match self.live_recalc_batches[..applied_count]
                .iter()
                .rev()
                .find(|b| b.recalc_payment || b.scra_reduction.is_some())
            {
                Some(b) => b.scra_reduction.map(|(o, n, u)| (o, n, b.ev_date, u)),
                None => self.rate_timeline
                    .temporary
                    .iter()
                    .rev()
                    .find(|&&(ce, cu, _, rule)| {
                        rule == RateChangePaymentRule::ReduceByInterestSaved
                            && self.payment_follows(ce)
                            && ce <= ev_date
                            && ev_date < cu
                    })
                    .map(|&(ce, cu, _, _)| {
                        (
                            self.rate_timeline.contract_rate_at(ce.add_days(-1)).0,
                            self.rate_timeline.contract_rate_at(ce).0,
                            ce,
                            Some(cu),
                        )
                    }),
            };

            if batch.recalc_payment && rem_terms > 0 {
                let starts = bd_list[first_fut].1;
                let before = self.regular_payment_on(starts.add_days(-1), *cur_reg_pmt);
                self.payments_until.retain(|&(first, _)| first < starts);
                let bd_known = self.bill_dates_known_on(ev_date, bd_list);
                let mut level_payment = |ledger: Option<(Ymd, i64, i64)>, recalc_bal: i64| -> Result<i64, String> {
                let start_bal = self.run_tail_bills(
                    ev_date,
                    first_fut,
                    known_len,
                    recalc_bal,
                    ledger,
                    open_override,
                    cap_to_billed_int,
                    effective_carry,
                    ctx.bal_mods_applied,
                    ctx.cur_set_aside,
                    0,
                    None,
                    &replaced_pmts,
                    &rates_known,
                    true,
                    rebuild_paid_future,
                    b_list,
                    &bd_known,
                    dc_list,
                    nb_list,
                    ae_list,
                    pa_list,
                    io_flags,
                )?
                .1;
                let formula = self.calc_pmt_equal(start_bal, rate_now_contract, rem_terms);
                let mut new_pmt = formula;
                if rem_terms > 1 && start_bal > 0 && !self.rate_timeline.is_suspended_at(ev_date) {
                    let mut gap = |p: i64| -> Result<i64, String> {
                        Ok(self.run_tail_bills(
                            ev_date,
                            first_fut,
                            known_len,
                            recalc_bal,
                            ledger,
                            open_override,
                            cap_to_billed_int,
                            effective_carry,
                            ctx.bal_mods_applied,
                            ctx.cur_set_aside,
                            p,
                            None,
                            &replaced_pmts,
                            &rates_known,
                            true,
                            rebuild_paid_future,
                            b_list,
                            &bd_known,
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
                Ok(new_pmt)
                };
                let mut new_pmt = level_payment(ledger, recalc_bal)?;
                // #359: Catching up does not raise the payment, and principal beyond all that was due lowers it (ADR 0011):
                // the lower one of the payment of that plan and the level payment on the real balance.
                if let Some((real_ledger, real_bal)) = real_start {
                    let level = level_payment(real_ledger, real_bal)?;
                    if level < new_pmt {
                        (new_pmt, ledger, recalc_bal) = (level, real_ledger, real_bal);
                    }
                }
                if batch.first_due_override.is_some() {
                    self.payments_until.push((starts, before));
                }
                // #363: After the look day, use the payment the loan arrives at when the bills until then are paid as listed.
                if let Some(&(_, listed)) = self.payments_to_come.iter().find(|&&(d, _)| ev_date > self.snapshot && d == ev_date) {
                    new_pmt = listed;
                }
                self.new_payments.push((ev_date, new_pmt));
                *cur_reg_pmt = new_pmt;
            }
            let base_for_commit = *cur_reg_pmt;
            self.run_tail_bills(
                ev_date,
                first_fut,
                b_list.len(),
                recalc_bal,
                ledger,
                open_override,
                cap_to_billed_int,
                effective_carry,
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
            self.taken_off_due_bills = false;
            *did_recalc = true;
            Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_live_recalc_up_to(&mut self, cutoff: Ymd,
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
                                   io_flags: &[bool]) -> Result<(), String> {
        while *lr_idx < self.live_recalc_batches.len()
            && (if strict_before {
                self.live_recalc_batches[*lr_idx].ev_date < cutoff
            } else {
                self.live_recalc_batches[*lr_idx].ev_date <= cutoff
            })
        {
            let batch = self.live_recalc_batches[*lr_idx].clone();
            *lr_idx += 1;
            if batch.only_if_reopened && !self.reopened_by_advance {
                continue;
            }
            self.take_advance_payment(batch.ev_date, cur_reg_pmt);
            let has_credit_spill = self.input.billing_model == BillingModel::Amortized
                && self.amort_int_credit_spilled_dates.contains(&batch.ev_date);
            let has_other_amort_trigger = self.set_aside_events.iter().any(|e| e.eff == batch.ev_date)
                || self.add_to_principal_events.iter().any(|e| e.eff == batch.ev_date)
                || self.forgive_events.iter().any(|e| e.0 == batch.ev_date && e.2 > 0)
                || self.re_age_events.iter().any(|e| e.0 == batch.ev_date)
                || self.term_recalc_after.iter().any(|e| e.0 == batch.ev_date)
                || self.rate_timeline.permanent.iter().any(|&(d, _, _, _)| d == batch.ev_date)
                || self.rate_timeline.temporary.iter().any(|&(d, u, _, _)| d == batch.ev_date || u == batch.ev_date);
            if self.input.billing_model == BillingModel::Amortized
                && self.input.interest_adjustment_credit_to_principal
                && !batch.recalc_payment
                && batch.scra_reduction.is_none()
                && batch.first_due_override.is_none()
                && !has_credit_spill
                && !has_other_amort_trigger
            {
                continue;
            }
            let is_amort_prin_move = self.input.billing_model == BillingModel::Amortized
                && (self.set_aside_events.iter().any(|e| e.eff == batch.ev_date)
                    || self.add_to_principal_events.iter().any(|e| e.eff == batch.ev_date)
                    || self.forgive_events.iter().any(|e| e.0 == batch.ev_date && e.2 > 0)
                    || has_credit_spill
                    || !self.amort_paid_ahead.is_empty());
            if is_amort_prin_move {
                self.reclass_paid_ahead = true;
            }
            let res = self.apply_one_recalc_batch(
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
            self.reclass_paid_ahead = false;
            res?;
        }
        self.take_advance_payment(if strict_before { cutoff.add_days(-1) } else { cutoff }, cur_reg_pmt);
        Ok(())
    }

    /// A partial `FORGIVE`, `ADD_TO_PRINCIPAL`, `SET_ASIDE`, and `RE_AGE` come before the payments
    /// of their day (#98, #134, #280), so on `AMORTIZED` those payments go to the updated bills.
    /// A `RATE`, `TERM`, or `PAYMENT` recalculation of the same day still follows the payments.
    /// On the other two models only a `RE_AGE` needs it (#362): the bills it withdrew are owed on later bills,
    /// so a payment of that day already goes to bills of the new plan.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn rebuild_before_payments(
        &mut self,
        day: Ymd,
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
        io_flags: &[bool],
    ) -> Result<bool, String> {
        let Some(batch) = self.live_recalc_batches.get(*lr_idx).filter(|b| b.ev_date == day) else {
            return Ok(false);
        };
        let is_amort = self.input.billing_model == BillingModel::Amortized;
        let principal_moved = is_amort
            && (self.set_aside_events.iter().any(|e| e.eff == day)
                || self.add_to_principal_events.iter().any(|e| e.eff == day)
                || self.forgive_events.iter().any(|e| e.0 == day && e.2 > 0)
                || self.amort_int_credit_spilled_dates.contains(&day));
        let has_pre_handoff_extra_prin = is_amort
            && !*did_recalc
            && self.opening_parsed.as_ref().is_some_and(|po| {
                po.op
                    .scheduled_principal_cents
                    .is_some_and(|sp| sp > po.op.principal_cents)
            });
        let has_pre_day_paid_ahead = is_amort
            && !batch.only_if_reopened
            && batch.first_due_override.is_none()
            && (self.amort_paid_ahead.iter().any(|&(pd, _)| pd < day)
                || has_pre_handoff_extra_prin);
        if self.rebuilt_on == Some(day)
            || !(principal_moved
                || self.re_age_events.iter().any(|e| e.0 == day)
                || has_pre_day_paid_ahead)
        {
            return Ok(false);
        }
        let keeps_payment = LiveRecalcBatch {
            ev_date: day,
            first_due_override: None,
            recalc_payment: false,
            scra_reduction: None,
            only_if_reopened: false,
        };
        self.rebuilt_on = Some(day);
        if !batch.recalc_payment && batch.scra_reduction.is_none() && batch.first_due_override.is_none() {
            *lr_idx += 1;
        }
        self.take_advance_payment(day.add_days(-1), cur_reg_pmt);
        let rebuild_paid_future = principal_moved || !self.amort_paid_ahead.is_empty();
        self.reclass_paid_ahead = rebuild_paid_future;
        let res = self.apply_one_recalc_batch(
            keeps_payment,
            *lr_idx,
            rebuild_paid_future,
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
        self.reclass_paid_ahead = false;
        res?;
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_re_age_up_to(&mut self, cutoff: Ymd,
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
                              sm_pair: [u8; 2]) -> Result<(), String> {
        while *r_idx < self.re_age_events.len() && self.re_age_events[*r_idx].0 <= cutoff {
            let (re_date, re_id, move_to_end) = self.re_age_events[*r_idx].clone();
            *r_idx += 1;
            let missed = |(b, &(_, due)): (&ServicingBill, &(Ymd, Ymd))| due <= re_date && b.remaining_due_cents > 0;
            if !move_to_end
                && bd_list.last().is_some_and(|&(_, last)| last <= re_date)
                && b_list.iter().zip(bd_list.iter()).any(missed)
            {
                warn_list.push(ServicingWarning {
                    code: "RE_AGE_NO_BILL_LEFT".into(),
                    id: Some(re_id.clone()),
                    date: Some(re_date.to_iso()),
                    message: format!(
                        "RE_AGE '{}' on {}: with moveMissedToEnd: false what was missed is asked on the last bill, and every bill is due already, so nothing changed. Use moveMissedToEnd: true or MODIFY.",
                        re_id, re_date
                    ),
                });
                continue;
            }
            // `AMORTIZED` keeps what was missed only in its bills, so with `moveMissedToEnd: false` it has to leave them too (#280).
            let amortized = self.input.billing_model == BillingModel::Amortized;
            let mut moved_count = 0usize;
            let mut moved_int = 0i64;
            let mut moved_prin = 0i64;
            for (b, &(_, due_y)) in b_list.iter_mut().zip(bd_list.iter()) {
                if due_y <= re_date && b.remaining_due_cents > 0 {
                    if move_to_end || amortized {
                        let missed_i = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                        moved_int = checked_add_i64(moved_int, missed_i, "reAgedInterest")?;
                        let missed_p = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                        moved_prin = checked_add_i64(moved_prin, missed_p, "reAgedPrincipal")?;
                        b.scheduled_interest_cents = b.paid_interest_cents;
                        b.scheduled_principal_cents = b.paid_principal_cents;
                        b.cut_cents = b.cut_cents.saturating_add(b.total_due_cents.saturating_sub(b.total_paid_cents).max(0));
                        b.total_due_cents = b.total_paid_cents;
                    }
                    b.remaining_due_cents = 0;
                    b.days_past_due = 0;
                    b.status = "PAID".into();
                    self.io_closed.insert(b.bill_no);
                    moved_count += 1;
                }
            }
            // `AMORTIZED` keeps unpaid interest only in its bills, so the interest moved now waits for the last bill (#132).
            if amortized && moved_int > 0 {
                let from = bd_list.iter().rposition(|&(_, due_y)| due_y <= re_date).unwrap_or(0);
                for waiting in ae_list.iter_mut().skip(from) {
                    *waiting = checked_add_i64(*waiting, moved_int, "reAgedInterest")?;
                }
            }
            // The principal moved bears scheduled interest from the day of the agreement, not from the due date before it (#280).
            if amortized && moved_prin > 0 {
                let aside: i64 = self.set_aside_events.iter().filter(|e| e.eff == re_date).map(|e| e.principal_cents).sum();
                let added_today = |id: &String| {
                    self.input.changes.iter().any(|c| {
                        matches!(c, ServicingChange::Term { id: t, effective_date, .. }
                            if t == id && Ymd::parse(effective_date) == Some(re_date))
                    })
                };
                let bill_left = b_list
                    .iter()
                    .zip(bd_list.iter())
                    .any(|(b, &(_, due_y))| due_y > re_date && !b.change_ids.iter().any(added_today));
                if bill_left && moved_prin > aside {
                    self.principal_moves.push((re_date, moved_prin - aside));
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
                if new_total > self.max_payments as usize {
                    return Err(format!(
                        "RE_AGE '{}' moving {} missed payments would reach {} payments, exceeding the {} payment limit for {:?}",
                        re_id, moved_count, new_total, self.max_payments, self.input.payment_frequency
                    ));
                }
                for _ in 0..moved_count {
                    let last_due = bd_list.last().map(|&(_, d)| d).unwrap_or(re_date);
                    let last_anc = pa_list.last().copied().unwrap_or(post_anc);
                    let last_freq = self.period_freqs.last().copied().unwrap_or(self.active_freq);
                    let mut next_d = next_due_date_after(
                        last_due,
                        last_freq,
                        last_anc,
                        sm_pair,
                    );
                    // After the last due date the added bills still fall due after the day of the agreement (#285).
                    let mut spans_more_than_one_period = false;
                    while next_d <= re_date {
                        let prev = next_d;
                        next_d = next_due_date_after(next_d, last_freq, last_anc, sm_pair);
                        if next_d <= prev {
                            break;
                        }
                        spans_more_than_one_period = true;
                    }
                    let open_d = if self.input.pre_bill_days > 0 {
                        let sh = next_d.add_days(-(self.input.pre_bill_days as i64));
                        if sh < last_due { last_due } else { sh }
                    } else {
                        next_d
                    };
                    let new_no = (b_list.len() + 1) as u32;
                    if spans_more_than_one_period {
                        self.mob_forced_by_days.insert(new_no);
                    }
                    let last_rate_m = self.rate_timeline.effective_rate_at(last_due);
                    let prev_dc = dc_list.last().copied().unwrap_or(0);
                    let prev_nb = nb_list.last().copied().unwrap_or(0);
                    let prev_ae = ae_list.last().copied().unwrap_or(0);
                    bd_list.push((open_d, next_d));
                    dc_list.push(prev_dc);
                    nb_list.push(prev_nb);
                    ae_list.push(prev_ae);
                    pa_list.push(last_anc);
                    io_flags.push(false);
                    self.added_on.push(re_date);
                    self.skipped_month_int.push(0);
                    self.period_freqs.push(last_freq);
                    let last_pair = self.period_sm_pairs.last().copied().unwrap_or(self.sm_pair);
                    self.period_sm_pairs.push(last_pair);
                    b_list.push(ServicingBill {
                        reopened: None,
                        cut_cents: 0,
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
                self.last_due = bd_list.last().map(|&(_, d)| d);
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn settle_modify_phase_a(&mut self, mi: usize,
                                 prin: &mut i64,
                                 unpaid_int: &mut i64,
                                 at_end_int_opt: Option<&mut i64>,
                                 sa_cents: &mut i64,
                                 tot_forg: &mut i64,
                                 tot_cap_prin: &mut i64,
                                 tot_sa_from_prin: &mut i64,
                                 tot_sa_from_int: &mut i64) -> Result<bool, String> {
        if mi >= self.modify_events.len() || self.modify_settled[mi] {
            return Ok(false);
        }
        let mv = &self.modify_events[mi];
        self.modify_settled[mi] = true;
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
        self.modify_phase_a_unpaid_int[mi] = Some((*unpaid_int).max(0));
        // Keep `THIRTY_360`, `THIRTY_360_US`, and `ACTUAL_ACTUAL_ICMA` anchor/frequency encoding
        // synchronized when Phase A runs before `apply_modify_up_to` (e.g. ahead of a forward refund,
        // #190/#195/#205/#260).
        let mut mod_pair = self.sm_pair;
        let _ = self.sync_modify_anchor_schedule(mv.eff, mv.first_due, &mut mod_pair);
        Ok(true)
    }

    pub(super) fn sync_modify_anchor_schedule(
        &mut self,
        eff: Ymd,
        first_due: Ymd,
        sm_pair: &mut [u8; 2],
    ) -> (u8, Option<u8>, Option<u8>) {
        let mod_freq = self.active_freq;
        let mod_use_anchor = matches!(
            mod_freq,
            PaymentFrequency::Monthly | PaymentFrequency::SemiMonthly
        ) || self.input.convention == DayCountConvention::ActualActualIcma;
        let mut mod_anchor = first_due.day;
        if mod_freq == PaymentFrequency::SemiMonthly {
            let matches_existing = sm_pair.iter().any(|&d| {
                d.min(days_in_month(first_due.year, first_due.month)) == first_due.day
            });
            if matches_existing {
                mod_anchor = (*sm_pair)[1];
            } else {
                *sm_pair = PaymentFrequency::default_semi_monthly_pair(mod_anchor);
            }
        }
        let mod_anchor = mod_freq.month_end_due_day(self.input.convention, mod_anchor, *sm_pair);
        let before = self.code_before(eff);
        let mod_anchor_opt_for_period = |is_first: bool| -> Option<u8> {
            if self.input.convention == DayCountConvention::ActualActualIcma {
                Some(encode_icma_anchor(mod_anchor, is_364_freq(mod_freq)))
            } else if self.input.convention == DayCountConvention::Thirty360Us {
                if !mod_use_anchor {
                    Some(encode_us30_anchor(0, mod_anchor >= 30))
                } else if is_first {
                    Some(encode_us30_anchor(
                        mod_anchor,
                        us30_rest_clamps_31st(before, eff, first_due, mod_anchor),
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
        let c0 = mod_anchor_opt_for_period(true);
        let c1 = mod_anchor_opt_for_period(false);
        if matches!(
            self.input.convention,
            DayCountConvention::Thirty360Us
                | DayCountConvention::Thirty360
                | DayCountConvention::ActualActualIcma
        ) && (self.input.convention == DayCountConvention::Thirty360Us || mod_use_anchor)
        {
            let asch = &mut self.anchor_schedule;
            asch.retain(|&(d, _)| d < eff);
            if let Some(v0) = c0 {
                asch.push((eff, v0));
                if let Some(v1) = c1 {
                    if v1 != v0 {
                        asch.push((first_due, v1));
                    }
                }
            }
        } else if self.input.convention == DayCountConvention::Thirty360 {
            let asch = &mut self.anchor_schedule;
            asch.retain(|&(d, _)| d < eff);
            asch.push((eff, 0));
        }
        (mod_anchor, c0, c1)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn sync_frequency_anchors_up_to(
        &mut self,
        d: Ymd,
        frequency_events: &[FrequencyEvent],
        frequency_idx: usize,
        post_last_bill_anchor: u8,
        active_sm_pair: [u8; 2],
        bill_dates: &[(Ymd, Ymd)],
        opening_current_period_start: Option<Ymd>,
        schedule_start: Ymd,
    ) {
        if !matches!(
            self.input.convention,
            DayCountConvention::Thirty360Us
                | DayCountConvention::Thirty360
                | DayCountConvention::ActualActualIcma
        ) {
            return;
        }
        for fe in frequency_events.iter().skip(frequency_idx) {
            if fe.eff > d {
                break;
            }
            let old_freq_rf = self.active_freq;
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
            let new_anchor_rf = new_freq_rf.month_end_due_day(self.input.convention, new_anchor_rf, new_sm_rf);
            let new_use_anchor_rf = matches!(
                new_freq_rf,
                PaymentFrequency::Monthly | PaymentFrequency::SemiMonthly
            ) || self.input.convention == DayCountConvention::ActualActualIcma;
            let fps_rf = bill_dates
                .iter()
                .rev()
                .find(|&&(_, bd)| bd <= fe.eff)
                .map(|&(_, bd)| bd)
                .or(opening_current_period_start)
                .or(self.opening_charged_through)
                .unwrap_or(schedule_start);
            let fps_rf = self
                .last_agreement
                .map(|(ad, _)| ad)
                .filter(|&ad| ad > fps_rf && ad < fe.eff)
                .unwrap_or(fps_rf);
            let first_keeps_old_rf = (old_freq_rf != PaymentFrequency::SemiMonthly || old_sm_rf == new_sm_rf)
                && old_freq_rf.is_whole_period(fps_rf, fe.first_due, old_anchor_rf, old_sm_rf);
            let before_rf = self.code_before(fe.eff);
            let code_rf = |is_first: bool| -> Option<u8> {
                if self.input.convention == DayCountConvention::ActualActualIcma {
                    let (a_day, a_freq) = if is_first && first_keeps_old_rf {
                        (old_anchor_rf, old_freq_rf)
                    } else {
                        (new_anchor_rf, new_freq_rf)
                    };
                    Some(encode_icma_anchor(a_day, is_364_freq(a_freq)))
                } else if self.input.convention == DayCountConvention::Thirty360Us {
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
            let asch = &mut self.anchor_schedule;
            if first_keeps_old_rf {
                asch.retain(|&(ad, _)| ad < fe.first_due);
                let prev_c = asch.last().map(|&(_, c)| c);
                if let Some(c1) = code_rf(false) {
                    if prev_c != Some(c1) {
                        asch.push((fe.first_due, c1));
                    }
                } else if self.input.convention == DayCountConvention::Thirty360 {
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
                } else if self.input.convention == DayCountConvention::Thirty360 {
                    asch.push((fe.eff, 0));
                }
            }
        }
    }

    pub(super) fn end_replaced_changes(&mut self, agreed: Ymd, kept: usize) {
        self.last_agreement = Some((agreed, kept));
        self.added_on.clear();
        self.due_dates_before.clear();
        self.payments_until.clear();
        self.skipped_set.retain(|&no| no as usize <= kept);
        self.skip_interest_rule_by_period.retain(|&no, _| no as usize <= kept);
        self.skip_agreed_on.retain(|&no, _| no as usize <= kept);
        for months in [&mut self.waived_skip_intervals, &mut self.at_end_skip_intervals] {
            months.retain(|&(from, _)| from < agreed);
            for m in months.iter_mut() {
                m.1 = m.1.min(agreed);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_later_changes(&mut self, agreed: Ymd,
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
                               sm_pair: &mut [u8; 2]) -> Result<(), String> {
        let next_agreement = self.agreement_days.iter().copied().find(|&d| d > agreed);
        let changes: Vec<(Ymd, &ServicingChange)> = self.later_changes
            .iter()
            .copied()
            .filter(|&(d, _)| d > agreed && next_agreement.is_none_or(|n| d < n))
            .collect();
        let balance_changes = self.bal_mods_as_of_snapshot
            .iter()
            .any(|&(d, _)| d > agreed && next_agreement.is_none_or(|n| d < n));
        if (changes.is_empty() && !balance_changes) || bd_list.len() <= kept {
            return Ok(());
        }
        let freq = self.active_freq;
        let max_bills = freq.max_payments() as usize;
        let first_start = Ymd::parse(&b_list[kept].period_start).unwrap_or(agreed);
        let mut dues: Vec<Ymd> = bd_list.iter().map(|&(_, d)| d).collect();
        let mut ids: Vec<Vec<String>> = b_list.iter().map(|b| b.change_ids.clone()).collect();
        let mut pairs_list: Vec<[u8; 2]> = self.period_sm_pairs.clone();
        pairs_list.resize(dues.len(), *sm_pair);
        let mut due_dates_before: Vec<(Ymd, Vec<Ymd>)> = Vec::new();
        let mut add_bills = |n: u32,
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
                self.added_on.push(on);
            }
            Ok(())
        };
        for (on, change) in changes {
            due_dates_before.push((on, dues.clone()));
            match change {
                ServicingChange::Skip { id, due_date, interest, extend_term, .. } => {
                    let target = Ymd::parse(due_date).ok_or_else(|| format!("Invalid SKIP dueDate: {}", due_date))?;
                    let pos = dues
                        .iter()
                        .position(|&d| d == target)
                        .filter(|&p| p >= kept)
                        .ok_or_else(|| not_a_due_date("SKIP", id, target, &dues[kept..]))?;
                    let no = (pos + 1) as u32;
                    self.skipped_set.insert(no);
                    self.skip_interest_rule_by_period.insert(no, *interest);
                    self.skip_agreed_on.insert(no, on);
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
                    *post_anc = freq.month_end_due_day(self.input.convention, anchor, *sm_pair);
                    move_due_dates(&mut dues, pos, new_due, freq, anchor, *sm_pair);
                    for (k, id_vec) in ids.iter_mut().enumerate().skip(pos) {
                        id_vec.push(id.clone());
                        // The month up to the moved date still counts from the old due day / pair, unless it moved to the end of February (#201, #210, #215).
                        if k > pos || moved_period_takes_new_due_day(self.input.convention, new_due) {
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
        self.due_dates_before = due_dates_before;
        self.sm_pair = *sm_pair;
        let template = b_list[kept].clone();
        b_list.truncate(kept);
        bd_list.truncate(kept);
        for list in [&mut *dc_list, &mut *nb_list, &mut *ae_list] {
            list.truncate(kept);
            list.resize(dues.len(), 0);
        }
        io_flags.truncate(kept);
        io_flags.resize(dues.len(), false);
        self.skipped_month_int.resize(dues.len(), 0);
        self.period_freqs.resize(dues.len(), freq);
        pairs_list.resize(dues.len(), *sm_pair);
        self.period_sm_pairs = pairs_list;
        for (k, id_vec) in ids.into_iter().enumerate().skip(kept) {
            let due = dues[k];
            let start = if k == kept { first_start } else { dues[k - 1] };
            let open = if self.input.pre_bill_days > 0 {
                due.add_days(-(self.input.pre_bill_days as i64)).max(start)
            } else {
                due
            };
            bd_list.push((open, due));
            b_list.push(ServicingBill {
                reopened: None,
                cut_cents: 0,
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
            let rule = self.skip_rule_of_pno((k + 1) as u32);
            if self.skipped_set.contains(&((k + 1) as u32)) && k + 1 < dues.len() {
                match rule {
                    SkipInterestRule::Waived => self.waived_skip_intervals.push((start, due)),
                    SkipInterestRule::AtEnd => self.at_end_skip_intervals.push((start, due)),
                    _ => {}
                }
            }
        }
        if self.input.convention == DayCountConvention::Thirty360Us
            || matches!(freq, PaymentFrequency::Monthly | PaymentFrequency::SemiMonthly)
            || self.input.convention == DayCountConvention::ActualActualIcma
        {
            let code = |due_prev: Ymd, due: Option<Ymd>, anchor: u8| {
                if self.input.convention == DayCountConvention::ActualActualIcma {
                    encode_icma_anchor(anchor, is_364_freq(freq))
                } else if self.input.convention != DayCountConvention::Thirty360Us {
                    anchor
                } else if matches!(freq, PaymentFrequency::Monthly | PaymentFrequency::SemiMonthly) {
                    encode_us30_anchor(anchor, us30_period_clamps_31st(due_prev, due, anchor))
                } else {
                    encode_us30_anchor(0, anchor >= 30)
                }
            };
            let asch = &mut self.anchor_schedule;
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
        let from = if self.input.billing_model == BillingModel::MonthlyOnBalance {
            from.max(self.interest_charged_to)
        } else {
            from
        };
        let ledger = (self.input.billing_model != BillingModel::Amortized).then_some((from, owed, 0));
        let mods_before = self.bal_mods_as_of_snapshot.iter().take_while(|&&(d, _)| d <= agreed).count();
        let known_len = b_list.len();
        self.run_tail_bills(
            agreed,
            kept,
            known_len,
            prin,
            ledger,
            None,
            false,
            None,
            mods_before,
            set_aside,
            pmt,
            None,
            &[],
            self.rate_overrides_m,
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
    }

    pub(super) fn mark_later_skip_months(&mut self, refund_day: Ymd, b_list: &[ServicingBill], bd_list: &[(Ymd, Ymd)]) {
        for (i, &agreed) in self.agreement_days.iter().enumerate() {
            if agreed > refund_day || self.last_agreement.is_some_and(|(done, _)| agreed <= done) {
                continue;
            }
            let next_agreement = self.agreement_days.get(i + 1).copied();
            let changes: Vec<&ServicingChange> = self.later_changes
                .iter()
                .filter(|&&(d, _)| d > agreed && next_agreement.is_none_or(|n| d < n))
                .map(|&(_, c)| c)
                .collect();
            let last_named = changes.iter().filter_map(|c| match c {
                ServicingChange::Skip { due_date, .. } | ServicingChange::DueDate { due_date, .. } => Ymd::parse(due_date),
                _ => None,
            });
            let Some(last_named) = last_named.max() else { continue };
            let by_frequency = self.frequency_events.iter().rev().find(|e| e.eff == agreed);
            let by_modify = self.modify_events.iter().rev().find(|e| e.eff == agreed);
            let Some(first_due) = by_frequency.map(|e| e.first_due).or(by_modify.map(|e| e.first_due)) else { continue };
            let freq = self.frequency_events
                .iter()
                .rev()
                .find(|e| e.eff <= agreed)
                .map_or(self.active_freq, |e| e.payment_frequency);
            let mut anchor = by_frequency.and_then(|e| e.due_day).unwrap_or(first_due.day);
            let mut pair = by_frequency
                .and_then(|e| e.due_days)
                .unwrap_or_else(|| PaymentFrequency::default_semi_monthly_pair(first_due.day));
            let first_start = b_list
                .get(bd_list.iter().take_while(|&&(_, d)| d <= agreed).count())
                .filter(|_| by_frequency.is_some() && self.input.billing_model == BillingModel::MonthlyOnBalance)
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
                let list = if rule == SkipInterestRule::Waived { &mut self.waived_skip_intervals } else { &mut self.at_end_skip_intervals };
                if from < to && !list.contains(&(from, to)) {
                    list.push((from, to));
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_modify_up_to(&mut self, cutoff: Ymd,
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
                              sm_pair: &mut [u8; 2]) -> Result<bool, String> {
        let mut applied_any = false;
        let mut at_end_ref = at_end_int_opt;
        let mut open_def_ref = open_def_opt;
        while *m_idx < self.modify_events.len()
            && (if strict_before {
                self.modify_events[*m_idx].eff < cutoff
            } else {
                self.modify_events[*m_idx].eff <= cutoff
            })
        {
            let cur_mi = *m_idx;
            let mv = self.modify_events[cur_mi].clone();
            *m_idx += 1;
            let already_settled_phase_a = self.modify_settled[cur_mi];
            self.modify_settled[cur_mi] = true;
            applied_any = true;
            let clear = mv.past_due_bills == ModifyPastDueBillsRule::Clear;
            let is_open = |b: &ServicingBill, due: Ymd| due <= mv.eff && b.remaining_due_cents > 0;

            // Roll any waiting `AT_END`/`NEXT_BILL`/`NEXT_PAYMENTS` skip interest into `*unpaid_int`
            // before modifying so it is never lost across a modification (#112, #117).
            let keep_len = bd_list.iter().take_while(|&&(_, d)| d <= mv.eff).count();
            if !already_settled_phase_a {
                if self.input.billing_model == BillingModel::Amortized {
                    let (w_np, w_nb, w_ae) = if keep_len > 0 {
                        (
                            dc_list.get(keep_len - 1).copied().unwrap_or(0),
                            nb_list.get(keep_len - 1).copied().unwrap_or(0),
                            ae_list.get(keep_len - 1).copied().unwrap_or(0),
                        )
                    } else {
                        (
                            open_def_ref.as_deref().copied().unwrap_or(0),
                            self.opening_next_bill_int,
                            self.opening_at_end_int,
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
                            if self.input.billing_model == BillingModel::Amortized {
                                self.principal_moves.push((mv.eff, cap_i));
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
                    let (bi, bp) = self.open_bill_int_prin_to_pay(b);
                    open_int += bi;
                    open_prin += bp;
                }
            }
            let eff_unpaid_int = if already_settled_phase_a {
                self.modify_phase_a_unpaid_int[cur_mi].unwrap_or(*unpaid_int)
            } else {
                *unpaid_int
            };
            if self.input.billing_model != BillingModel::Amortized {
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
                        b.cut_cents = b.cut_cents.saturating_add(b.total_due_cents.saturating_sub(b.total_paid_cents).max(0));
                        b.total_due_cents = b.total_paid_cents;
                        b.remaining_due_cents = 0;
                        b.days_past_due = 0;
                        b.status = "PAID".into();
                        self.io_closed.insert(b.bill_no);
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
                    let aw = &mut self.agreement_warnings;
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
            self.skipped_month_int.truncate(keep_len);
            self.period_freqs.truncate(keep_len);
            self.period_sm_pairs.truncate(keep_len);
            self.overridden_bill_dates.clear();
            self.io_end = self.io_end.min(keep_len);
            self.io_taken_off.retain(|&no, _| no as usize <= keep_len);
            self.end_replaced_changes(mv.eff, keep_len);
            self.mob_forced_by_days.retain(|&no| no as usize <= keep_len);
            if keep_len > 0 {
                dc_list[keep_len - 1] = 0;
                nb_list[keep_len - 1] = 0;
                ae_list[keep_len - 1] = 0;
            }

            let mod_freq = self.active_freq;
            let mod_ppy = mod_freq.periods_per_year_u32();
            let (mod_anchor, mod_c0, mod_c1) =
                self.sync_modify_anchor_schedule(mv.eff, mv.first_due, sm_pair);
            let mod_anchor_opt_for_period = |is_first: bool| -> Option<u8> {
                if is_first { mod_c0 } else { mod_c1 }
            };
            *post_anc = mod_anchor;
            let mod_rate_m = mv
                .annual_rate_m
                .unwrap_or_else(|| self.rate_timeline.contract_rate_at(mv.eff).0);

            // What stays due in bills left open is excluded from the new modified terms (#112).
            let (mod_prin, mod_open_int) = match self.modify_keep_day.filter(|m| m.day == mv.eff && !clear) {
                Some(mk) => (mk.mod_prin.max(0), mk.mod_open_int.max(0)),
                None => ((*prin - open_prin).max(0), (eff_unpaid_int - open_int).max(0)),
            };
            let mod_sa = *sa_cents;
            // In AMORTIZED, `mod_open_int` is now embedded into the new bills' `scheduled_interest_cents`,
            // so move it out of `amort_opening_int_remaining` onto `dc_list[keep_len - 1]` (prevents double-count!).
            if self.input.billing_model == BillingModel::Amortized && mod_open_int > 0 {
                let moved_oi = (*unpaid_int).max(0).min(mod_open_int);
                *unpaid_int = (*unpaid_int - moved_oi).max(0);
                if let Some(last_dc) = dc_list.last_mut() {
                    *last_dc = checked_add_i64(*last_dc, mod_open_int, "modifyKeptDeferredInt")?;
                } else if let Some(od) = open_def_ref.as_deref_mut() {
                    *od = checked_add_i64(*od, mod_open_int, "modifyKeptDeferredInt")?;
                }
            }

            // #360 (incl. Comment 1): A month a payment had charged ahead is not charged again: the plan bears interest from its due date on.
            // If that is the first new due date or later, the first bill has no interest, and its period still starts on the day of the agreement.
            let mod_from = if self.input.billing_model == BillingModel::MonthlyOnBalance
                && self.interest_charged_to < mv.first_due
            {
                mv.eff.max(self.interest_charged_to)
            } else {
                mv.eff
            };
            // Helper to simulate a candidate payment over a list of due dates starting from `mod_from`
            let mob_first_mod_by_days = self.input.billing_model == BillingModel::MonthlyOnBalance
                && !mod_freq.is_whole_period(mod_from, mv.first_due, mod_anchor, *sm_pair);
            let sim_modify = |due_list: &[Ymd], pmt_c: i64| -> Result<(i64, i64), String> {
                let mut sb = mod_prin;
                let mut si_rem = mod_open_int;
                let mut s_sa = mod_sa;
                let mut prev = mod_from;
                let mut tot_int = mod_open_int;
                let mut last_pmt = 0i64;
                for (i, &due_d) in due_list.iter().enumerate() {
                    let p_int = if sb <= 0
                        || (self.input.billing_model == BillingModel::MonthlyOnBalance
                            && due_d <= self.interest_charged_to)
                    {
                        0
                    } else if self.input.billing_model == BillingModel::MonthlyOnBalance
                        && !(i == 0 && mob_first_mod_by_days)
                    {
                        let num = (sb as i128) * (mod_rate_m as i128);
                        let den = (mod_ppy as i128) * 1_000_000i128;
                        i128_to_i64_checked(round_rational(num, den, self.input.rounding_mode), "modMobInt")?
                    } else {
                        try_interest_cents_exact(
                            sb,
                            mod_rate_m,
                            prev,
                            due_d,
                            self.input.convention,
                            self.input.rounding_mode,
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
                    if keep_len + (n as usize) > self.max_payments as usize {
                        return Err(format!(
                            "MODIFY '{}' total payments {} exceed {} limit",
                            mv.id,
                            keep_len + n as usize,
                            self.max_payments
                        ));
                    }
                    (build_n_dates(n), p)
                }
                (Some(n), None) => {
                    if keep_len + (n as usize) > self.max_payments as usize {
                        return Err(format!(
                            "MODIFY '{}' total payments {} exceed {} limit",
                            mv.id,
                            keep_len + n as usize,
                            self.max_payments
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
                    let max_rem = (self.max_payments as usize).saturating_sub(keep_len);
                    let mut dts: Vec<Ymd> = Vec::new();
                    let mut sb = mod_prin;
                    let mut si_rem = mod_open_int;
                    let mut s_sa = mod_sa;
                    let mut prev = mod_from;
                    let mut k = 0u32;
                    while sb > 0 || si_rem > 0 || s_sa > 0 {
                        if dts.len() >= max_rem {
                            return Err(format!(
                                "MODIFY '{}' paymentCents {} does not amortize balance within {} payment limit",
                                mv.id, p, self.max_payments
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
                            || (self.input.billing_model == BillingModel::MonthlyOnBalance
                                && due_d <= self.interest_charged_to)
                        {
                            0
                        } else if self.input.billing_model == BillingModel::MonthlyOnBalance
                            && !(k == 0 && mob_first_mod_by_days)
                        {
                            let num = (sb as i128) * (mod_rate_m as i128);
                            let den = (mod_ppy as i128) * 1_000_000i128;
                            i128_to_i64_checked(round_rational(num, den, self.input.rounding_mode), "modMobInt")?
                        } else {
                            try_interest_cents_exact(
                                sb,
                                mod_rate_m,
                                prev,
                                due_d,
                                self.input.convention,
                                self.input.rounding_mode,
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
            let mut prev = mod_from;
            let mut tot_rem_int = mod_open_int;
            let mut last_bill_pmt = 0i64;
            let n_new = new_due_dates.len();
            for (j, &due_d) in new_due_dates.iter().enumerate() {
                let p_int = if sb <= 0
                    || (self.input.billing_model == BillingModel::MonthlyOnBalance
                        && due_d <= self.interest_charged_to)
                {
                    0
                } else {
                    // The payment was solved at the agreed rate. What a bill asks follows the rates really in force on its days:
                    // a stop of interest that still runs, or a rate change agreed later. `MONTHLY_ON_BALANCE` keeps the rate of
                    // the month's first day for the whole month; only a stop of interest cuts the month.
                    let is_mob = self.input.billing_model == BillingModel::MonthlyOnBalance;
                    let (cut, base_m, rates) = if is_mob {
                        mob_period_rate_plan(
                            self.rate_timeline,
                            self.rate_overrides_m,
                            self.effective_base_rate_m,
                            prev,
                            due_d,
                            self.input.partial_months.period_length_is_by_days(),
                            None,
                        )
                    } else {
                        (true, self.effective_base_rate_m, self.rate_overrides_m.to_vec())
                    };
                    if is_mob && !cut && !(j == 0 && mob_first_mod_by_days) {
                        let num = (sb as i128) * (base_m as i128);
                        let den = (mod_ppy as i128) * 1_000_000i128;
                        i128_to_i64_checked(round_rational(num, den, self.input.rounding_mode), "modMobInt")?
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
                            self.rate_timeline.has_suspension_in(prev, due_d),
                            !self.input.partial_months.period_length_is_by_days() && self.input.partial_months.extra_principal_is_by_days(),
                        );
                        mob_accrue_across_rates_and_anchors(
                            sb,
                            prev,
                            due_d,
                            base_m,
                            &rates,
                            self.input.convention,
                            self.input.rounding_mode,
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
                            self.input.convention,
                            self.input.rounding_mode,
                            mod_anchor_opt_for_period(j == 0),
                            mod_ppy,
                            None,
                            None,
                        )?
                        .0
                    }
                };
                if j == 0 && mob_first_mod_by_days {
                    self.mob_forced_by_days.insert((keep_len + 1) as u32);
                } else if j == 0 {
                    self.mob_forced_by_days.remove(&((keep_len + 1) as u32));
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
                let open_d = if self.input.pre_bill_days > 0 {
                    let sh = due_d.add_days(-(self.input.pre_bill_days as i64));
                    if sh < prev { prev } else { sh }
                } else {
                    due_d
                };
                let new_no = (b_list.len() + 1) as u32;
                let bill_rate_m = self.rate_timeline.effective_rate_at(prev);
                bd_list.push((open_d, due_d));
                dc_list.push(si_rem);
                nb_list.push(0);
                ae_list.push(0);
                pa_list.push(mod_anchor);
                io_flags.push(false);
                self.skipped_month_int.push(0);
                self.period_freqs.push(mod_freq);
                self.period_sm_pairs.push(*sm_pair);
                self.bill_period_accrued_by_due.insert(due_d, p_int);
                b_list.push(ServicingBill {
                    reopened: None,
                    cut_cents: 0,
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
            let last_of_day = self.modify_events.get(*m_idx).is_none_or(|e| e.eff > mv.eff)
                && !self.frequency_events.iter().any(|e| e.eff == mv.eff);
            if last_of_day {
                if let Some(od) = open_def_ref.as_deref() {
                    self.opening_deferred_int = *od;
                }
                let amortized = self.input.billing_model == BillingModel::Amortized;
                self.apply_later_changes(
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
            self.last_due = bd_list.last().map(|&(_, d)| d);
        }
        Ok(applied_any)
    }

    pub(super) fn cut_month(&self, new_balance: i64, from: Ymd, agreed: Ymd, replaced: Option<&ServicingBill>, was_io: bool) -> Result<CutMonth, String> {
        let mut moved: Vec<DatedCents> = self.principal_moves.clone();
        moved.extend(self.bal_mods_as_of_snapshot.iter().copied());
        moved.extend(self.amort_refund_moves.iter().copied());
        if was_io {
            // Interest-only bills follow the real balance day by day.
            moved.extend(self.amort_paid_ahead.iter().copied());
        }
        moved.retain(|&(d, _)| d > from && d <= agreed);
        moved.sort_by_key(|m| m.0);
        let mut refunded = 0i64;
        for &(d, a) in self.amort_refund_moves.iter() {
            if d > from && d <= agreed {
                refunded = checked_add_i64(refunded, a, "cutMonthRefunded")?;
            }
        }
        let counted = match replaced.filter(|_| !was_io) {
            Some(b) => {
                let planned = match self.paid_month_cut.filter(|&(first_day, _)| first_day == from) {
                    Some((_, balance)) => balance,
                    None => checked_add_i64(b.opening_balance_cents, b.balance_mod_cents, "cutMonthCounted")?,
                };
                checked_add_i64(planned, refunded, "cutMonthCounted")?
            }
            None => new_balance,
        };
        if counted != new_balance {
            moved.push((agreed, checked_sub_i64(new_balance, counted, "cutMonthDelta")?));
        }
        let brought = self.opening_parsed.as_ref().and_then(|po| {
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
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_frequency_up_to(&mut self, cutoff: Ymd,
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
                                 sm_pair: &mut [u8; 2]) -> Result<bool, String> {
        let mut applied_any = false;
        let mut open_def_ref = open_def_opt;
        while *f_idx < self.frequency_events.len()
            && (if strict_before {
                self.frequency_events[*f_idx].eff < cutoff
            } else {
                self.frequency_events[*f_idx].eff <= cutoff
            })
        {
            let fe = self.frequency_events[*f_idx].clone();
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
            let amortized = self.input.billing_model == BillingModel::Amortized;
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
                    self.opening_next_bill_int,
                    self.opening_at_end_int,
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
                    let aw = &mut self.agreement_warnings;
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
            self.skipped_month_int.truncate(keep_len);
            self.period_freqs.truncate(keep_len);
            self.period_sm_pairs.truncate(keep_len);
            self.overridden_bill_dates.clear();
            self.io_end = self.io_end.min(keep_len);
            self.io_taken_off.retain(|&no, _| no as usize <= keep_len);
            let prev_agreement_date = self.last_agreement.map(|(d, _)| d);
            self.end_replaced_changes(fe.eff, keep_len);
            self.mob_forced_by_days.retain(|&no| no as usize <= keep_len);
            if keep_len > 0 {
                dc_list[keep_len - 1] = 0;
                nb_list[keep_len - 1] = 0;
                ae_list[keep_len - 1] = 0;
            }
            let first_period_start = bd_list
                .last()
                .map(|&(_, d)| d)
                .or(self.opening_charged_through)
                .or_else(|| self.opening_parsed.as_ref().and_then(|po| po.current_period_start))
                .unwrap_or(self.schedule_start);
            let first_period_start = open_bill_start
                .filter(|&d| d > first_period_start && d <= fe.eff)
                .unwrap_or(first_period_start);
            // #192: Days before `fe.eff` inside a superseded `WAIVED` skip month stay free across all 3 models.
            let first_period_start = if self.waived_skip_intervals
                .iter()
                .any(|&(a, b)| a <= first_period_start && b >= fe.eff)
            {
                fe.eff
            } else {
                first_period_start
            };

            let old_freq = self.active_freq;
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
            self.active_freq = new_freq;
            if new_freq == PaymentFrequency::SemiMonthly {
                *sm_pair = new_sm_pair;
            }
            let new_anchor = new_freq.month_end_due_day(self.input.convention, new_anchor, new_sm_pair);
            *post_anc = new_anchor;
            let new_use_anchor = matches!(
                new_freq,
                PaymentFrequency::Monthly | PaymentFrequency::SemiMonthly
            ) || self.input.convention == DayCountConvention::ActualActualIcma;
            let freq_rate_m = self.rate_timeline.contract_rate_at(fe.eff).0;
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
                Some(self.cut_month(freq_prin, first_period_start, fe.eff, replaced.as_ref(), was_io)?)
            } else {
                None
            };
            if let Some(cut) = &cut {
                // The payoffs until the first due date count the month the same way (#202).
                let moves = &mut self.principal_moves;
                let known: Vec<DatedCents> = moves
                    .iter()
                    .copied()
                    .chain(self.bal_mods_as_of_snapshot.iter().copied())
                    .filter(|&(d, _)| d > first_period_start && d <= fe.eff)
                    .collect();
                let mut fresh = cut.moved.clone();
                for m in known {
                    if let Some(at) = fresh.iter().position(|f| *f == m) {
                        fresh.remove(at);
                    }
                }
                moves.append(&mut fresh);
                self.amort_refund_moves.retain(|&(d, _)| d <= first_period_start || d > fe.eff);
                self.amort_paid_ahead.clear();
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
                .or_else(|| self.opening_parsed.as_ref().and_then(|po| po.current_period_start))
                .or(self.opening_charged_through)
                .unwrap_or(self.schedule_start);
            let period_start_for_freq_check = prev_agreement_date
                .filter(|&d| d > period_start_for_freq_check && d < fe.eff)
                .unwrap_or(period_start_for_freq_check);
            let period_start_for_freq_check = if self.waived_skip_intervals
                .iter()
                .any(|&(a, b)| a <= period_start_for_freq_check && b >= fe.eff)
            {
                fe.eff
            } else {
                period_start_for_freq_check
            };
            let first_keeps_old_freq = (old_freq != PaymentFrequency::SemiMonthly || old_sm_pair == new_sm_pair)
                && old_freq.is_whole_period(period_start_for_freq_check, fe.first_due, old_anchor, old_sm_pair);
            let first_is_whole_old_period = self.input.billing_model == BillingModel::MonthlyOnBalance && first_keeps_old_freq;
            let first_mob_ppy = if first_is_whole_old_period {
                old_freq.periods_per_year_u32()
            } else {
                new_ppy
            };
            let mob_first_freq_by_days = self.input.billing_model == BillingModel::MonthlyOnBalance
                && !first_is_whole_old_period
                && !new_freq.is_whole_period(first_period_start, fe.first_due, new_anchor, new_sm_pair);
            let freq_first_prev = first_period_start;
            let dsi_accrued_through = accrued_through_opt.unwrap_or(fe.eff.max(first_period_start));
            let before = self.code_before(fe.eff);
            let new_anchor_opt_for_period = |is_first: bool| -> Option<u8> {
                if self.input.convention == DayCountConvention::ActualActualIcma {
                    let (a_day, a_freq) = if is_first && first_keeps_old_freq {
                        (old_anchor, old_freq)
                    } else {
                        (new_anchor, new_freq)
                    };
                    Some(encode_icma_anchor(a_day, is_364_freq(a_freq)))
                } else if self.input.convention == DayCountConvention::Thirty360Us {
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
            if self.input.convention == DayCountConvention::Thirty360Us
                || self.input.convention == DayCountConvention::Thirty360
                || new_use_anchor
            {
                let asch = &mut self.anchor_schedule;
                if first_keeps_old_freq {
                    // #204 #5 / #205 / H3-freq-bw-0228: keep the open whole transition period on
                    // the old anchor/frequency until `fe.first_due` so one-piece and handed-over match identically.
                    asch.retain(|&(d, _)| d < fe.first_due);
                    let prev_c = asch.last().map(|&(_, c)| c);
                    if let Some(c1) = new_anchor_opt_for_period(false) {
                        if prev_c != Some(c1) {
                            asch.push((fe.first_due, c1));
                        }
                    } else if self.input.convention == DayCountConvention::Thirty360 {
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
                    } else if self.input.convention == DayCountConvention::Thirty360 {
                        asch.push((fe.eff, 0));
                    }
                }
            }
            // #186 Case 4 + causality: Only rate changes effective on or before `fe.eff` may affect
            // the rebuilt schedule; future rate changes are applied chronologically later.
            let earlier_rates: Vec<(Ymd, i64)> = self.rate_overrides_m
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
                if self.input.billing_model == BillingModel::MonthlyOnBalance
                    && !self.input.partial_months.period_length_is_by_days()
                {
                    let (_, r_m, trans) = mob_period_rate_plan(
                        self.rate_timeline,
                        rates,
                        self.effective_base_rate_m,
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
                        self.input.convention,
                        self.input.rounding_mode,
                        self.effective_anchor_opt,
                        &self.anchor_schedule,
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
                        self.effective_base_rate_m,
                        rates,
                        self.input.convention,
                        self.input.rounding_mode,
                        self.effective_anchor_opt,
                        &self.anchor_schedule,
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
                        || (self.input.billing_model == BillingModel::MonthlyOnBalance
                            && due_d <= self.interest_charged_to)
                    {
                        0
                    } else if self.input.billing_model == BillingModel::MonthlyOnBalance
                        && !(i == 0 && mob_first_freq_by_days)
                    {
                        let p_ppy = if i == 0 { first_mob_ppy } else { new_ppy };
                        let num = (sb as i128) * (freq_rate_m as i128);
                        let den = (p_ppy as i128) * 1_000_000i128;
                        i128_to_i64_checked(round_rational(num, den, self.input.rounding_mode), "freqMobInt")?
                    } else if self.input.billing_model == BillingModel::DailySimpleInterest {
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
                        || (self.input.billing_model == BillingModel::MonthlyOnBalance
                            && due_d <= self.interest_charged_to)
                    {
                        0
                    } else if self.input.billing_model == BillingModel::MonthlyOnBalance
                        && !(k == 0 && mob_first_freq_by_days)
                    {
                        let p_ppy = if k == 0 { first_mob_ppy } else { new_ppy };
                        let num = (sb as i128) * (freq_rate_m as i128);
                        let den = (p_ppy as i128) * 1_000_000i128;
                        i128_to_i64_checked(round_rational(num, den, self.input.rounding_mode), "freqMobInt")?
                    } else if self.input.billing_model == BillingModel::DailySimpleInterest {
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
                    || (self.input.billing_model == BillingModel::MonthlyOnBalance
                        && due_d <= self.interest_charged_to)
                {
                    0
                } else if self.input.billing_model == BillingModel::MonthlyOnBalance {
                    // The rate of the period's first day counts for the whole period; only a stop of interest cuts it.
                    let (cut, base_m, rates) = mob_period_rate_plan(
                        self.rate_timeline,
                        self.rate_overrides_m,
                        self.effective_base_rate_m,
                        prev,
                        due_d,
                        self.input.partial_months.period_length_is_by_days(),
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
                            self.rate_timeline.has_suspension_in(prev, due_d),
                            !self.input.partial_months.period_length_is_by_days() && self.input.partial_months.extra_principal_is_by_days(),
                        );
                        mob_accrue_across_rates_and_anchors(
                            sb,
                            prev,
                            due_d,
                            base_m,
                            &rates,
                            self.input.convention,
                            self.input.rounding_mode,
                            self.effective_anchor_opt,
                            &self.anchor_schedule,
                            p_ppy,
                            wps,
                            None,
                            None,
                        )?
                        .0
                    } else {
                        let num = (sb as i128) * (base_m as i128);
                        let den = (p_ppy as i128) * 1_000_000i128;
                        i128_to_i64_checked(round_rational(num, den, self.input.rounding_mode), "freqMobInt")?
                    }
                } else if self.input.billing_model == BillingModel::DailySimpleInterest {
                    let eff_from = prev.max(dsi_accrued_through);
                    if due_d <= eff_from {
                        0
                    } else {
                        freq_interest_at(self.rate_overrides_m, sb, eff_from, due_d, j == 0)?
                    }
                } else {
                    // What a bill asks follows the rates really in force on its days, as in `MODIFY`.
                    amortized_interest_at(self.rate_overrides_m, sb, prev, due_d, j == 0)?
                };
                if j == 0 && mob_first_freq_by_days {
                    self.mob_forced_by_days.insert((keep_len + 1) as u32);
                } else if j == 0 {
                    self.mob_forced_by_days.remove(&((keep_len + 1) as u32));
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
                let open_d = if self.input.pre_bill_days > 0 {
                    let sh = due_d.add_days(-(self.input.pre_bill_days as i64));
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
                self.skipped_month_int.push(0);
                self.period_freqs.push(if j == 0 && first_keeps_old_freq { old_freq } else { new_freq });
                self.period_sm_pairs.push(if j == 0 && first_keeps_old_freq { old_sm_pair } else { new_sm_pair });
                self.bill_period_accrued_by_due.insert(due_d, p_int);
                let bill_rate_m = self.rate_timeline.effective_rate_at(prev);
                b_list.push(ServicingBill {
                    reopened: None,
                    cut_cents: 0,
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
            if self.frequency_events.get(*f_idx).is_none_or(|e| e.eff > fe.eff) {
                if let Some(od) = open_def_ref.as_deref() {
                    self.opening_deferred_int = *od;
                }
                self.apply_later_changes(
                    fe.eff,
                    keep_len,
                    if amortized { freq_prin } else { prin },
                    *unpaid_int,
                    if self.input.billing_model == BillingModel::DailySimpleInterest {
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
            self.last_due = bd_list.last().map(|&(_, d)| d);
        }
        Ok(applied_any)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn refresh_io_bills(&mut self, prin_tl: &[(Ymd, i64)],
                            changed_at: Option<Ymd>,
                            use_opening_balance_at_start: bool,
                            b_list: &mut [ServicingBill],
                            bd_list: &[(Ymd, Ymd)],
                            dc_list: &mut [i64],
                            nb_list: &mut [i64],
                            ae_list: &mut [i64],
                            io_flags: &[bool],
                            pa_list: &[u8]) -> Result<i64, String> {
        let by_rule = !use_opening_balance_at_start;
        let touched = by_rule && !(self.io_taken_off.is_empty() && self.io_closed.is_empty());
        let has_prepaid_io = self.input.billing_model == BillingModel::Amortized
            && self.opening_prepaid_io.iter().any(|&b| b);
        if (self.active_io_periods == 0 && !has_prepaid_io) || (prin_tl.len() <= 1 && !touched) {
            return Ok(0);
        }
        for idx in self.onboarding_unpaid_count..b_list.len() {
            if !io_flags.get(idx).copied().unwrap_or(false) {
                continue;
            }
            let period = b_list[idx].bill_no;
            let due_d = bd_list[idx].1;
            if changed_at.is_some_and(|cd| due_d <= cd) {
                continue;
            }
            let p_start = Ymd::parse(&b_list[idx].period_start).unwrap_or(self.schedule_start);
            if due_d <= p_start {
                continue;
            }
            let anc_opt = if self.input.convention == DayCountConvention::Thirty360Us {
                self.effective_anchor_opt
            } else if self.use_anchor_for_conv {
                Some(pa_list.get(idx).copied().unwrap_or(self.effective_first_anchor))
            } else {
                None
            };
            let open_p = prin_tl
                .iter()
                .rev()
                .find(|(d, _)| *d <= p_start)
                .map(|(_, p)| *p)
                .unwrap_or(self.initial_balance);
            // #145 Small #8: On the first post-handoff IO bill after a mid-month handoff, preserve
            // the pre-handoff stub interest and only accrue post-handoff `[opening.asOf, due)`.
            let mid_handoff = if idx == self.onboarding_unpaid_count {
                self.opening_parsed.as_ref().and_then(|po| {
                    if po.as_of <= p_start || po.as_of >= due_d {
                        return None;
                    }
                    let pre_stub = if self.input.billing_model == BillingModel::DailySimpleInterest {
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
                            self.effective_base_rate_m,
                            self.rate_overrides_m,
                            self.input.convention,
                            self.input.rounding_mode,
                            anc_opt,
                            &self.anchor_schedule,
                            self.ppy_u32,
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
                    self.effective_base_rate_m,
                    self.rate_overrides_m,
                    self.input.convention,
                    self.input.rounding_mode,
                    anc_opt,
                    &self.anchor_schedule,
                    self.ppy_u32,
                    None,
                    None,
                )?;
                period_int = checked_add_i64(period_int, tail_i, "ioBillInt")?;
            }
            if use_opening_balance_at_start {
                if self.skipped_set.contains(&period) {
                    let old_own = self.skipped_month_int
                        .get(idx)
                        .copied()
                        .unwrap_or(period_int);
                    let delta = period_int - old_own;
                    if let Some(own) = self.skipped_month_int.get_mut(idx) {
                        *own = period_int;
                    }
                    if delta != 0 {
                        match self.skip_rule_of_pno(period) {
                            SkipInterestRule::Waived => {}
                            SkipInterestRule::NextBill | SkipInterestRule::NextPayments => {
                                let is_next_bill = matches!(self.skip_rule_of_pno(period), SkipInterestRule::NextBill);
                                let mut first_after: Option<usize> = None;
                                for j in idx..b_list.len() {
                                    if j > idx && !self.skipped_set.contains(&b_list[j].bill_no) {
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
                                        if self.skipped_set.contains(&b_list[j].bill_no) {
                                            let own_skip = self.skipped_month_int.get(j).copied().unwrap_or(0);
                                            if matches!(self.skip_rule_of_pno(b_list[j].bill_no), SkipInterestRule::NextPayments) {
                                                dc_list[j] = carry.saturating_add(own_skip);
                                            } else {
                                                dc_list[j] = carry;
                                            }
                                            carry = dc_list[j].saturating_add(nb_list[j]);
                                        } else {
                                            let own_j = self.bill_period_accrued_by_due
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
                    let period_mods: Vec<(Ymd, i64)> = self.bal_mods_as_of_snapshot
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
                if self.io_closed.contains(&period) {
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
                        self.opening_deferred_int,
                        self.opening_next_bill_int,
                        "ioBillCarry",
                    )?
                };
                period_int = checked_add_i64(period_int, carry_prev, "ioBillInt")?;
                let taken = self.io_taken_off.get(&period).copied().unwrap_or(0);
                period_int = (period_int - taken).max(0);
            } else {
                if let Some(own) = self.skipped_month_int.get_mut(idx) {
                    *own = period_int;
                }
                if self.skipped_set.contains(&period) || self.io_closed.contains(&period) {
                    continue;
                }
                period_int = self.io_asks(idx, b_list, io_flags).0;
            }
            let is_last_io = idx + 1 == b_list.len();
            let b = &mut b_list[idx];
            if use_opening_balance_at_start {
                let period_mods: Vec<(Ymd, i64)> = self.bal_mods_as_of_snapshot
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
                b.balance_mod_cents = self.bal_mods_as_of_snapshot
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
            let td = if self.input.fees_count_toward_delinquency {
                checked_add_i64(period_int, b.scheduled_fees_cents, "ioBillTotalDue")?
            } else {
                period_int
            };
            b.total_due_cents = td;
            b.remaining_due_cents = (td - b.total_paid_cents).max(0);
        }
        let nsc = self.non_slice_credits_for(b_list);
        let mut reclass = rebalance_io_bills(
            b_list,
            io_flags,
            self.onboarding_unpaid_count,
            self.allow_io_pull_back,
            self.input.fees_count_toward_delinquency,
            self.fees_last_outside_io,
            &nsc,
        );
        // #381 Point 4: Refresh `AMORTIZED` prepaid future IO periods carried across hand-over
        // when subsequent principal payments lower the balance before their due dates.
        if has_prepaid_io && use_opening_balance_at_start {
            for k in 0..self.opening_prepaid_periods.len() {
                if !self.opening_prepaid_io.get(k).copied().unwrap_or(false) {
                    continue;
                }
                let (p_start, due_d, _, old_paid_int) = self.opening_prepaid_periods[k];
                if due_d <= self.schedule_start
                    || due_d <= p_start
                    || changed_at.is_some_and(|cd| due_d <= cd)
                {
                    continue;
                }
                let orig_open = self
                    .opening_prepaid_io_orig_open
                    .get(k)
                    .copied()
                    .unwrap_or(self.opening_prepaid_periods[k].2);
                let bal_offset = orig_open.saturating_sub(self.initial_balance);
                let anc_opt = if self.input.convention == DayCountConvention::Thirty360Us {
                    self.effective_anchor_opt
                } else if self.use_anchor_for_conv {
                    Some(self.effective_first_anchor)
                } else {
                    None
                };
                let open_p = prin_tl
                    .iter()
                    .rev()
                    .find(|(d, _)| *d <= p_start)
                    .map(|(_, p)| p.saturating_add(bal_offset).max(0))
                    .unwrap_or(orig_open);
                let mut cur_d = p_start;
                let mut cur_p = open_p;
                let mut new_paid_int = 0i64;
                for &(pd, np) in prin_tl {
                    let adj_np = np.saturating_add(bal_offset).max(0);
                    if pd > cur_d && pd < due_d {
                        if cur_p > 0 {
                            let (seg_i, _) = accrue_across_rates_and_anchors(
                                cur_p,
                                cur_d,
                                pd,
                                self.effective_base_rate_m,
                                self.rate_overrides_m,
                                self.input.convention,
                                self.input.rounding_mode,
                                anc_opt,
                                &self.anchor_schedule,
                                self.ppy_u32,
                                None,
                                None,
                            )?;
                            new_paid_int = checked_add_i64(new_paid_int, seg_i, "prepaidIoInt")?;
                        }
                        cur_d = pd;
                        cur_p = adj_np;
                    } else if pd == cur_d {
                        cur_p = adj_np;
                    }
                }
                if due_d > cur_d && cur_p > 0 {
                    let (tail_i, _) = accrue_across_rates_and_anchors(
                        cur_p,
                        cur_d,
                        due_d,
                        self.effective_base_rate_m,
                        self.rate_overrides_m,
                        self.input.convention,
                        self.input.rounding_mode,
                        anc_opt,
                        &self.anchor_schedule,
                        self.ppy_u32,
                        None,
                        None,
                    )?;
                    new_paid_int = checked_add_i64(new_paid_int, tail_i, "prepaidIoInt")?;
                }
                let delta = old_paid_int - new_paid_int;
                self.opening_prepaid_periods[k].2 = open_p;
                self.opening_prepaid_periods[k].3 = new_paid_int;
                if delta > 0 {
                    let mut extra = delta;
                    for b in b_list.iter_mut().skip(self.onboarding_unpaid_count) {
                        if extra <= 0 {
                            break;
                        }
                        let take = extra.min(b.remaining_due_cents);
                        let to_int =
                            take.min((b.scheduled_interest_cents - b.paid_interest_cents).max(0));
                        let to_prin = (take - to_int)
                            .min((b.scheduled_principal_cents - b.paid_principal_cents).max(0));
                        let to_fees = take - to_int - to_prin;
                        b.paid_interest_cents += to_int;
                        b.paid_principal_cents += to_prin;
                        b.paid_fees_cents += to_fees;
                        b.total_paid_cents += take;
                        b.remaining_due_cents -= take;
                        extra -= take;
                    }
                    reclass = checked_add_i64(reclass, delta, "prepaidIoReclass")?;
                } else if delta < 0 && self.allow_io_pull_back {
                    let mut pull = -delta;
                    for b in b_list.iter_mut().skip(self.onboarding_unpaid_count).rev() {
                        if pull <= 0 {
                            break;
                        }
                        let slice_sum = b
                            .payments
                            .iter()
                            .map(|s| s.total_cents)
                            .fold(0i64, i64::saturating_add);
                        let avail = b.total_paid_cents.saturating_sub(slice_sum).max(0);
                        let take = pull.min(avail);
                        if take <= 0 {
                            continue;
                        }
                        let from_f = take.min(b.paid_fees_cents.max(0));
                        let from_p = (take - from_f).min(b.paid_principal_cents.max(0));
                        let from_i = (take - from_f - from_p).min(b.paid_interest_cents.max(0));
                        b.paid_fees_cents -= from_f;
                        b.paid_principal_cents -= from_p;
                        b.paid_interest_cents -= from_i;
                        b.total_paid_cents -= from_f + from_p + from_i;
                        b.remaining_due_cents =
                            (b.total_due_cents - b.total_paid_cents).max(0);
                        pull -= from_f + from_p + from_i;
                    }
                    reclass = checked_add_i64(reclass, delta, "prepaidIoReclass")?;
                }
            }
        }
        Ok(reclass)
    }

    pub(super) fn paid_ahead_for_refund(&self, linked_id: Option<&str>) -> bool {
        if let Some(lid) = linked_id {
            if let Some(d) = self.input.deposits.iter().find(|d| d.id == lid) {
                return match d.excess_to {
                    Some(DepositExcessPolicy::NextBills) => true,
                    Some(DepositExcessPolicy::Principal) => false,
                    None => !self.input.convert_excess_to_principal,
                };
            }
        }
        !self.input.convert_excess_to_principal
    }

    /// Unwind fee/added-interest gap credits previously applied on `eff` so a second payment
    /// arriving on the same day allocates cash identically to a single combined payment (#381 Point 11).
    pub(super) fn unwind_same_day_fee_gaps(
        &mut self,
        eff: Ymd,
        b_list: &mut [ServicingBill],
    ) -> i64 {
        let Some(g) = self.fee_gap_day.as_mut() else {
            return 0;
        };
        if g.day != eff || g.applied.is_empty() || g.rem_before.len() != b_list.len() {
            return 0;
        }
        let mut unwound_ci = 0i64;
        for (bi, ci, cp, cf, from_fee) in g.applied.drain(..) {
            if let Some(b) = b_list.get_mut(bi) {
                let take = ci.saturating_add(cp).saturating_add(cf);
                b.paid_interest_cents = (b.paid_interest_cents - ci).max(0);
                b.paid_principal_cents = (b.paid_principal_cents - cp).max(0);
                b.paid_fees_cents = (b.paid_fees_cents - cf).max(0);
                b.total_paid_cents = (b.total_paid_cents - take).max(0);
                b.remaining_due_cents = b.remaining_due_cents.saturating_add(take);
                b.late_fee_credit_cents = (b.late_fee_credit_cents - from_fee).max(0);
                unwound_ci = unwound_ci.saturating_add(ci);
            }
        }
        for p in &mut g.paid {
            p.4 = 0;
            p.5 = 0;
        }
        self.late_fee_credits.truncate(g.lfc_start);
        self.bill_gap_credits.truncate(g.bgc_start);
        unwound_ci
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn credit_dated_fee_gaps(&mut self, dep_id: &str,
                                 eff: Ymd,
                                 net_cash: i64,
                                 dated_fees_paid: i64,
                                 added_interest_paid: i64,
                                 rem_before: &[i64],
                                 order: &[usize],
                                 b_list: &mut [ServicingBill],
                                 bd_list: &[(Ymd, Ymd)]) -> Result<i64, String> {
        // #366 & #381 Point 11: Two payments of one day count as one: fees/added-interest the first one paid
        // are unwound before the second allocates cash and re-credited across the day's combined payment.
        let net_cash_of_dep = net_cash;
        let own_fees = if self.input.fees_count_toward_delinquency {
            0
        } else {
            dated_fees_paid.max(0)
        };
        let own_added_int = added_interest_paid.max(0);
        let mut gap_day = match self.fee_gap_day.take().filter(|g| g.day == eff && g.rem_before.len() == rem_before.len()) {
            Some(g) => g,
            None => FeeGapDay {
                day: eff,
                rem_before: rem_before.to_vec(),
                paid: Vec::new(),
                applied: Vec::new(),
                lfc_start: self.late_fee_credits.len(),
                bgc_start: self.bill_gap_credits.len(),
            },
        };
        gap_day.paid.retain(|p| p.0 != dep_id);
        let left_before: i64 = gap_day.paid.iter().map(|p| p.1.saturating_sub(p.4).max(0)).fold(0i64, i64::saturating_add);
        let int_left_before: i64 = gap_day.paid.iter().map(|p| p.2.saturating_sub(p.5).max(0)).fold(0i64, i64::saturating_add);
        let net_cash = gap_day.paid.iter().map(|p| p.3).fold(net_cash, i64::saturating_add);
        let rem_day_start = gap_day.rem_before.clone();
        let rem_before = rem_day_start.as_slice();
        let mut fee_credit = own_fees.saturating_add(left_before);
        let mut int_credit = own_added_int.saturating_add(int_left_before);
        gap_day.paid.push((dep_id.to_string(), own_fees, own_added_int, net_cash_of_dep, 0, 0));
        self.fee_gap_day = Some(gap_day);
        if fee_credit <= 0 && int_credit <= 0 {
            return Ok(0);
        }
        // Only the first upcoming bill that was unpaid before the day's payments (#66).
        let first_upcoming = (0..rem_before.len()).find(|&i| bd_list[i].1 > eff && rem_before[i] > 0);
        // #182: Respect applyTo restrictions when added-interest credit spills onto upcoming bills.
        let pays_principal = self.input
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
        let cash_after_due = net_cash.saturating_sub(due_rem_before_total).max(0);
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
            let fee_can_credit = due_y <= eff
                || (first_upcoming == Some(bi) && cash_after_due >= rem_before[bi]);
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
                // #297: Take late-fee gap credit off principal first so bill interest stays due
                // for a second payment on the same day.
                let f_cp = from_fee.min(p_rem);
                let f_ci = from_fee.saturating_sub(f_cp).min(i_rem);
                let f_cf = from_fee.saturating_sub(f_cp).saturating_sub(f_ci);
                let a_ci = from_int.min(i_rem.saturating_sub(f_ci));
                let a_cp = from_int.saturating_sub(a_ci).min(p_rem.saturating_sub(f_cp));
                let ci = f_ci.saturating_add(a_ci);
                let cp = f_cp.saturating_add(a_cp);
                let cf = take.saturating_sub(ci).saturating_sub(cp);
                b.paid_interest_cents = checked_add_i64(b.paid_interest_cents, ci, "paidInterestCents")?;
                b.paid_principal_cents = checked_add_i64(b.paid_principal_cents, cp, "paidPrincipalCents")?;
                b.paid_fees_cents = checked_add_i64(b.paid_fees_cents, cf, "paidFeesCents")?;
                b.total_paid_cents = checked_add_i64(b.total_paid_cents, take, "billTotalPaidCents")?;
                if from_fee > 0 {
                    b.late_fee_credit_cents =
                        checked_add_i64(b.late_fee_credit_cents, from_fee, "lateFeeCreditCents")?;
                }
                b.remaining_due_cents = (b.remaining_due_cents - take).max(0);
                credited_int = checked_add_i64(credited_int, ci, "feePushedIntCents")?;
                fee_credit -= from_fee;
                int_credit -= from_int;
                let mut rem_f_cp = f_cp;
                let mut rem_f_ci = f_ci;
                let mut rem_f_cf = f_cf;
                let mut rem_a_ci = ci - f_ci;
                let mut rem_a_cp = cp - f_cp;
                let mut rem_a_cf = cf - f_cf;
                if let Some(g) = self.fee_gap_day.as_mut() {
                    g.applied.push((bi, ci, cp, cf, from_fee));
                    // #366 & #381 Point 11: The first payments' fees and added interest are used up first,
                    // and each credit record is attributed to the deposit whose fee/added-interest cash funded it.
                    let mut used_f = from_fee;
                    let mut used_i = from_int;
                    for p in &mut g.paid {
                        let take_f = used_f.min(p.1.saturating_sub(p.4).max(0));
                        if take_f > 0 {
                            p.4 = p.4.saturating_add(take_f);
                            used_f -= take_f;
                            let p_cp = take_f.min(rem_f_cp);
                            rem_f_cp -= p_cp;
                            let p_ci = (take_f - p_cp).min(rem_f_ci);
                            rem_f_ci -= p_ci;
                            let p_cf = (take_f - p_cp - p_ci).min(rem_f_cf);
                            rem_f_cf -= p_cf;
                            self.late_fee_credits
                                .push((p.0.clone(), eff, b.bill_no, take_f));
                            self.bill_gap_credits.push(BillGapCreditRecord {
                                deposit_id: p.0.clone(),
                                bill_no: b.bill_no,
                                is_fee: true,
                                ci: p_ci,
                                cp: p_cp,
                                cf: p_cf,
                            });
                        }
                        let take_i = used_i.min(p.2.saturating_sub(p.5).max(0));
                        if take_i > 0 {
                            p.5 = p.5.saturating_add(take_i);
                            used_i -= take_i;
                            let p_ci = take_i.min(rem_a_ci);
                            rem_a_ci -= p_ci;
                            let p_cp = (take_i - p_ci).min(rem_a_cp);
                            rem_a_cp -= p_cp;
                            let p_cf = (take_i - p_ci - p_cp).min(rem_a_cf);
                            rem_a_cf -= p_cf;
                            self.bill_gap_credits.push(BillGapCreditRecord {
                                deposit_id: p.0.clone(),
                                bill_no: b.bill_no,
                                is_fee: false,
                                ci: p_ci,
                                cp: p_cp,
                                cf: p_cf,
                            });
                        }
                    }
                }
                let rem_f_tot = rem_f_cp.saturating_add(rem_f_ci).saturating_add(rem_f_cf);
                if rem_f_tot > 0 {
                    self.late_fee_credits
                        .push((dep_id.to_string(), eff, b.bill_no, rem_f_tot));
                    self.bill_gap_credits.push(BillGapCreditRecord {
                        deposit_id: dep_id.to_string(),
                        bill_no: b.bill_no,
                        is_fee: true,
                        ci: rem_f_ci,
                        cp: rem_f_cp,
                        cf: rem_f_cf,
                    });
                }
                let rem_a_tot = rem_a_ci.saturating_add(rem_a_cp).saturating_add(rem_a_cf);
                if rem_a_tot > 0 {
                    self.bill_gap_credits.push(BillGapCreditRecord {
                        deposit_id: dep_id.to_string(),
                        bill_no: b.bill_no,
                        is_fee: false,
                        ci: rem_a_ci,
                        cp: rem_a_cp,
                        cf: rem_a_cf,
                    });
                }
            }
            if due_y > eff && rem_before[bi] > 0 {
                // Issue #66: look ONLY at the first upcoming bill that was unpaid before this deposit
                // (whether or not this deposit already paid it in full). Never carry fee cash onto a later bill!
                // #182: zero `fee_credit` so added-interest credit may continue to subsequent bills.
                fee_credit = 0;
            }
        }
        Ok(credited_int)
    }


}
