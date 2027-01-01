use super::helpers::*;
use super::late_fees::*;
use super::refunds_and_reopen::*;
use super::schedule_state::*;
use super::setup::*;
use super::types::*;
use crate::date::Ymd;
use crate::dsi::{accrue_across_rates_and_anchors, AccrualStretchLine};
use crate::{checked_add_i64, checked_sub_i64};
use std::collections::HashMap;

#[allow(clippy::too_many_arguments)]
fn spread_amort_np_payment_onto_due_bills(
    eff: Ymd,
    dep_id: &str,
    mut rem_int: i64,
    mut rem_prin: i64,
    bills: &mut [ServicingBill],
    bill_dates: &[(Ymd, Ymd)],
    touched: &mut Vec<u32>,
    bill_allocs: &mut Vec<DepositBillAllocation>,
) -> Result<(), String> {
    for (b, &(_, due_y)) in bills.iter_mut().zip(bill_dates.iter()) {
        if due_y > eff || b.remaining_due_cents <= 0 {
            continue;
        }
        let i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
        let pi = rem_int.min(i_rem).min(b.remaining_due_cents);
        rem_int -= pi;
        let rem_after_i = (b.remaining_due_cents - pi).max(0);
        let p_rem = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
        let pp = rem_prin.min(p_rem).min(rem_after_i);
        rem_prin -= pp;
        let spent = checked_add_i64(pi, pp, "nearPayoffBillSpent")?;
        if spent > 0 {
            b.paid_interest_cents = checked_add_i64(b.paid_interest_cents, pi, "paidInterestCents")?;
            b.paid_principal_cents = checked_add_i64(b.paid_principal_cents, pp, "paidPrincipalCents")?;
            b.total_paid_cents = checked_add_i64(b.total_paid_cents, spent, "billTotalPaidCents")?;
            b.remaining_due_cents = (b.remaining_due_cents - spent).max(0);
            if let Some(last_s) = b.payments.last_mut().filter(|s| s.deposit_id == dep_id) {
                last_s.allocated_interest_cents =
                    checked_add_i64(last_s.allocated_interest_cents, pi, "sliceInt")?;
                last_s.allocated_principal_cents =
                    checked_add_i64(last_s.allocated_principal_cents, pp, "slicePrin")?;
                last_s.total_cents = checked_add_i64(last_s.total_cents, spent, "sliceTot")?;
            } else {
                b.payments.push(BillPaymentSlice {
                    deposit_id: dep_id.to_string(),
                    effective_date: eff.to_iso(),
                    allocated_fees_cents: 0,
                    allocated_interest_cents: pi,
                    allocated_principal_cents: pp,
                    total_cents: spent,
                });
            }
            b.split_payment = b.payments.len() > 1;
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
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn apply_post_maturity_amort_refund_to_bills(
    ref_d: Ymd,
    reopened_on_any: Option<Ymd>,
    running_loan_principal: i64,
    rev_prin: i64,
    rev_int: i64,
    rev_prin_on_top: i64,
    unbilled_rev_int: i64,
    prev_last_unpaid_p: i64,
    prev_last_unpaid_i: i64,
    bills: &mut [ServicingBill],
    bill_reopen_due_floor: &mut [Option<Ymd>],
) -> Result<(), String> {
    if bills.is_empty() {
        return Ok(());
    }
    let last_i = bills.len() - 1;
    if reopened_on_any.is_some() && (rev_prin > 0 || rev_int > 0) {
        // #250: Subsequent post-maturity refund on an already-reopened AMORTIZED
        // loan (same day or staggered). Keep previously reopened principal on the
        // final bill, settle earlier underpaid bills at paid totals (#244), and add
        // any reversed principal/interest not already placed on the final bill
        // (capped at unbilled principal so open bills never overshoot running principal).
        for b in bills.iter_mut().take(last_i) {
            if b.total_paid_cents < b.total_due_cents {
                b.scheduled_fees_cents = b.paid_fees_cents;
                b.scheduled_interest_cents = b.paid_interest_cents;
                b.scheduled_principal_cents = b.paid_principal_cents;
                b.total_due_cents = b.total_paid_cents;
                b.remaining_due_cents = 0;
                b.days_past_due = 0;
                b.status = "PAID".into();
            }
        }
        let last_b = &mut bills[last_i];
        let cur_last_unpaid_p = (last_b.scheduled_principal_cents - last_b.paid_principal_cents).max(0);
        let already_on_last_p = (cur_last_unpaid_p - prev_last_unpaid_p).max(0);
        let already_on_last_i = ((last_b.scheduled_interest_cents - last_b.paid_interest_cents).max(0)
            - prev_last_unpaid_i)
            .max(0);
        let add_p = (rev_prin - already_on_last_p)
            .max(0)
            .min((running_loan_principal - cur_last_unpaid_p).max(0));
        let add_i = (rev_int - already_on_last_i).max(0);
        let add_tot = checked_add_i64(add_p, add_i, "amortPostMatRefundTotal")?;
        if add_tot > 0 {
            let was_zero_rem = last_b.remaining_due_cents == 0;
            last_b.scheduled_principal_cents =
                checked_add_i64(last_b.scheduled_principal_cents, add_p, "amortPostMatRefundPrin")?;
            last_b.scheduled_interest_cents =
                checked_add_i64(last_b.scheduled_interest_cents, add_i, "amortPostMatRefundInt")?;
            last_b.total_due_cents =
                checked_add_i64(last_b.total_due_cents, add_tot, "amortPostMatRefundDue")?;
            last_b.remaining_due_cents =
                checked_add_i64(last_b.remaining_due_cents, add_tot, "amortPostMatRefundRem")?;
            if was_zero_rem {
                bill_reopen_due_floor[last_i] = Some(
                    bill_reopen_due_floor[last_i].map_or(ref_d, |e| e.max(ref_d)),
                );
            }
        }
    } else if rev_prin_on_top > 0 || unbilled_rev_int > 0 {
        // #160 / #245: Post-maturity follow-up refunds on an already-open AMORTIZED
        // loan place only unbilled principal (capped so sum of open bill principal
        // never exceeds running principal) and unbilled interest onto the term's last bill.
        let open_bill_prin: i64 = bills
            .iter()
            .map(|b| (b.scheduled_principal_cents - b.paid_principal_cents).max(0))
            .fold(0i64, i64::saturating_add);
        let add_p = rev_prin_on_top
            .max(0)
            .min((running_loan_principal - open_bill_prin).max(0));
        let add_i = unbilled_rev_int.max(0);
        let add_tot = checked_add_i64(add_p, add_i, "amortPostMatRefundTotal")?;
        if add_tot > 0 {
            let last_b = &mut bills[last_i];
            let was_zero_rem = last_b.remaining_due_cents == 0;
            last_b.scheduled_principal_cents =
                checked_add_i64(last_b.scheduled_principal_cents, add_p, "amortPostMatRefundPrin")?;
            last_b.scheduled_interest_cents =
                checked_add_i64(last_b.scheduled_interest_cents, add_i, "amortPostMatRefundInt")?;
            last_b.total_due_cents =
                checked_add_i64(last_b.total_due_cents, add_tot, "amortPostMatRefundDue")?;
            last_b.remaining_due_cents =
                checked_add_i64(last_b.remaining_due_cents, add_tot, "amortPostMatRefundRem")?;
            if was_zero_rem {
                bill_reopen_due_floor[last_i] = Some(
                    bill_reopen_due_floor[last_i].map_or(ref_d, |e| e.max(ref_d)),
                );
            }
        }
    }
    Ok(())
}

/// Adds interest or principal owed onto the last bill (#277).
fn add_to_last_bill(b: &mut ServicingBill, int: i64, prin: i64) -> Result<(), String> {
    let more = checked_add_i64(int, prin, "lastBillMore")?;
    if more > 0 {
        // #381 Point 15: If the bill was closed with a forgiven shortfall (`forgiveRemaining` / `smallBalanceCents`),
        // trim that shortfall before reopening so `total_paid + remaining_due == total_due` stays exact.
        if b.status == "PAID" && b.remaining_due_cents == 0 && b.total_paid_cents < b.total_due_cents {
            let gap = b.total_due_cents - b.total_paid_cents;
            let cut_p = gap.min((b.scheduled_principal_cents - b.paid_principal_cents).max(0));
            let cut_i = (gap - cut_p).min((b.scheduled_interest_cents - b.paid_interest_cents).max(0));
            b.scheduled_principal_cents -= cut_p;
            b.scheduled_interest_cents -= cut_i;
            b.total_due_cents = b.total_paid_cents;
        }
        b.scheduled_interest_cents = checked_add_i64(b.scheduled_interest_cents, int, "lastBillInterest")?;
        b.scheduled_principal_cents = checked_add_i64(b.scheduled_principal_cents, prin, "lastBillPrincipal")?;
        b.total_due_cents = checked_add_i64(b.total_due_cents, more, "lastBillTotalDue")?;
        b.remaining_due_cents = checked_add_i64(b.remaining_due_cents, more, "lastBillRemaining")?;
        if b.status == "PAID" {
            b.status = "OPEN".into();
        }
    }
    Ok(())
}

/// Splits a payment made after the last due date the way bills are paid before it: one bill at a
/// time (`PER_BILL`), or part by part over all bills (`ALL_DUE_BILLS`). Unbilled interest since the
/// last due date belongs to the last slot (#281).
#[allow(clippy::too_many_arguments)]
fn split_after_last_due(
    bills: &[ServicingBill],
    bill_dates: &[(Ymd, Ymd)],
    eff: Ymd,
    parts: &[&str],
    per_bill: bool,
    mut cash: i64,
    int_owed: i64,
    prin_owed: i64,
) -> (i64, i64, Vec<(usize, i64, i64)>) {
    let mut put: Vec<(usize, i64, i64)> = bills
        .iter()
        .zip(bill_dates)
        .enumerate()
        .filter(|(_, (b, &(_, due)))| due <= eff && b.remaining_due_cents > 0)
        .map(|(i, _)| (i, 0, 0))
        .collect();
    let n = put.len();
    let mut steps: Vec<(usize, bool)> = Vec::with_capacity((n + 1) * parts.len());
    if per_bill {
        for k in 0..n.max(1) {
            for is_int in parts.iter().map(|p| *p == "INTEREST") {
                steps.push((k, is_int));
                if k + 1 == n {
                    steps.push((n, is_int));
                }
            }
        }
    } else {
        // #298.3: Under ALL_DUE_BILLS, pay all due bills across buckets first, then the post-maturity slot.
        for p in parts {
            steps.extend((0..n).map(|k| (k, *p == "INTEREST")));
        }
        for p in parts {
            steps.push((n, *p == "INTEREST"));
        }
    }
    let (mut int_left, mut prin_left) = (int_owed.max(0), prin_owed.max(0));
    for (k, is_int) in steps {
        let left = if is_int { &mut int_left } else { &mut prin_left };
        let mut take = cash.min(*left).max(0);
        if let Some(slot) = put.get_mut(k) {
            let b = &bills[slot.0];
            let asked = if is_int {
                b.scheduled_interest_cents - b.paid_interest_cents
            } else {
                b.scheduled_principal_cents - b.paid_principal_cents
            };
            take = take.min(asked.max(0)).min((b.remaining_due_cents - slot.1 - slot.2).max(0));
            if is_int {
                slot.1 += take;
            } else {
                slot.2 += take;
            }
        }
        cash -= take;
        *left -= take;
    }
    (int_owed.max(0) - int_left, prin_owed.max(0) - prin_left, put)
}

/// Books `(bill index, interest, principal)` onto bills, slices, and deposit allocations (#278, #281).
fn put_on_bills(
    bills: &mut [ServicingBill],
    put: &[(usize, i64, i64)],
    dep_id: &str,
    eff: Ymd,
    touched: &mut Vec<u32>,
    allocs: &mut Vec<DepositBillAllocation>,
) -> Result<(), String> {
    for &(i, pi, pp) in put {
        let b = &mut bills[i];
        let spent = checked_add_i64(pi, pp, "billSpentCents")?;
        if spent > 0 {
            b.paid_interest_cents = checked_add_i64(b.paid_interest_cents, pi, "paidInterestCents")?;
            b.paid_principal_cents = checked_add_i64(b.paid_principal_cents, pp, "paidPrincipalCents")?;
            b.total_paid_cents = checked_add_i64(b.total_paid_cents, spent, "billTotalPaidCents")?;
            b.remaining_due_cents = (b.remaining_due_cents - spent).max(0);
            if let Some(s) = b.payments.last_mut().filter(|s| s.deposit_id == dep_id) {
                s.allocated_interest_cents = checked_add_i64(s.allocated_interest_cents, pi, "sliceInt")?;
                s.allocated_principal_cents = checked_add_i64(s.allocated_principal_cents, pp, "slicePrin")?;
                s.total_cents = checked_add_i64(s.total_cents, spent, "sliceTot")?;
            } else {
                b.payments.push(BillPaymentSlice {
                    deposit_id: dep_id.to_string(),
                    effective_date: eff.to_iso(),
                    allocated_fees_cents: 0,
                    allocated_interest_cents: pi,
                    allocated_principal_cents: pp,
                    total_cents: spent,
                });
            }
            b.split_payment = b.payments.len() > 1;
            if !touched.contains(&b.bill_no) {
                touched.push(b.bill_no);
            }
            if let Some(a) = allocs.iter_mut().find(|a| a.bill_no == b.bill_no) {
                a.allocated_interest_cents = checked_add_i64(a.allocated_interest_cents, pi, "baInt")?;
                a.allocated_principal_cents = checked_add_i64(a.allocated_principal_cents, pp, "baPrin")?;
                a.total_cents = checked_add_i64(a.total_cents, spent, "baTot")?;
                a.bill_remaining_after_cents = b.remaining_due_cents;
            } else {
                allocs.push(DepositBillAllocation {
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
    Ok(())
}

#[allow(unused_variables, unused_mut, unused_assignments)]
pub(super) fn run_amort_engine(
    setup: &LoanSetup<'_>,
    mut sched: &mut ScheduleState<'_, '_>,
    run: &mut RunState,
    mut late_fee_hook: Option<&mut LateFeeCutoffHook<'_>>,
    payoff_out: &mut Option<(Ymd, &mut Option<Vec<PayoffScheduleDay>>)>,
) -> Result<(), String> {
    let LoanSetup {
        input, start, schedule_start, snapshot, as_known_on,
        effective_base_rate_m, ppy_u32, initial_balance,
        effective_first_anchor, effective_anchor_opt, use_anchor_for_conv,
        active_io_periods, onboarding_unpaid_count,
        opening_next_bill_int, opening_at_end_int, mut opening_deferred_int, opening_exact_carry, opening_stub_opt, opening_split_opt,
        post_snapshot_dep_start,
        last_bill_date, on_due_date_mode, fees_last_outside_io, allow_io_pull_back,
        ref default_waterfall, ref opening_parsed, ref rate_timeline, ref rate_overrides_m,
        ref bal_mods_as_of_snapshot, ref parsed_changes, ref parsed_int_adjs,
        ref modify_events, ref frequency_events, ref re_age_events, ref forgive_events,
        ref add_to_principal_events, ref set_aside_events, ref live_recalc_batches,
        ref indexed_deposits, ref forward_refunds,
        ..
    } = *setup;
    let mut active_regular_pmt = run.active_regular_pmt;
    let mut active_sm_pair = run.active_sm_pair;
    let mut post_last_bill_anchor = run.post_last_bill_anchor;
    let mut set_aside_cents = run.set_aside_cents;
    let mut total_capitalized_principal_cents = run.total_capitalized_principal_cents;
    let mut total_set_aside_from_principal_cents = run.total_set_aside_from_principal_cents;
    let mut total_set_aside_from_interest_cents = run.total_set_aside_from_interest_cents;
    let mut total_refunded_cents = run.total_refunded_cents;
    let mut total_overpayment_cents = run.total_overpayment_cents;
    let mut total_forgiven_cents = run.total_forgiven_cents;
    let mut written_off_small_balance_cents = run.written_off_small_balance_cents;
    let mut held_early_payments_cents = run.held_early_payments_cents;
    let mut unused_interest_credit_cents = run.unused_interest_credit_cents;
    let mut settled_origination_fee_rebate_cents = run.settled_origination_fee_rebate_cents;
    let mut paid_off_date = run.paid_off_date;
    let mut settled_on_any = run.settled_on_any;
    let mut reopened_on_any = run.reopened_on_any;
    let mut refund_chain: Option<RefundChain> = None;
    let mut live_recalc_occurred = run.live_recalc_occurred;
    let mut modify_idx = run.modify_idx;
    let mut frequency_idx = run.frequency_idx;
    let mut re_age_idx = run.re_age_idx;
    let mut live_recalc_idx = run.live_recalc_idx;
    let mut closing_at_end_int = run.closing_at_end_int;
    let mut closing_next_bill_int = run.closing_next_bill_int;
    let mut closing_next_bill_paid_int = run.closing_next_bill_paid_int;
    let mut closing_at_end_int_for_snap = run.closing_at_end_int_for_snap;
    let mut closing_regular_pmt = run.closing_regular_pmt;
    let mut dsi_principal = run.dsi_principal;
    let mut dsi_unpaid_interest = run.dsi_unpaid_interest;
    let mut dsi_cursor = run.dsi_cursor;
    let mut dsi_bal_mod_idx = run.dsi_bal_mod_idx;
    let mut amort_paid_off = run.amort_paid_off;
    let mut amort_settled_on = run.amort_settled_on;
    let mut amort_forgiven_prin = run.amort_forgiven_prin;
    let mut amort_int_credit_to_prin = run.amort_int_credit_to_prin;
    let mut amort_forgiven_int = run.amort_forgiven_int;
    let mut amort_opening_int_remaining = run.amort_opening_int_remaining;
    let mut mob_closing_last_assessed = run.mob_closing_last_assessed;
    let mut mob_closing_billed_unpaid_interest = run.mob_closing_billed_unpaid_interest;
    let mut mob_closing_open_billed_prin = run.mob_closing_open_billed_prin;
    let mut mob_closing_stub_interest = run.mob_closing_stub_interest;
    let mut mob_closing_split = run.mob_closing_split;
    let mut mob_closing_split_wps = run.mob_closing_split_wps;
    let mut dsi_closing_unpaid_interest = run.dsi_closing_unpaid_interest;
    let mut dsi_neg_int_adj_credits = run.dsi_neg_int_adj_credits;
    let mut dsi_closing_carry = run.dsi_closing_carry;
    let mut dsi_closing_stretch_origin = run.dsi_closing_stretch_origin;
    let mut amort_unapplied_int_credit_final = run.amort_unapplied_int_credit_final;
    let mut amort_fee_pushed_int_final = run.amort_fee_pushed_int_final;
    let mut amort_io_overpaid_credit_final = run.amort_io_overpaid_credit_final;
    let mut amort_opening_prin_reclass = run.amort_opening_prin_reclass;
    let mut amort_unmatched_refund_prin = run.amort_unmatched_refund_prin;
    let mut amort_post_near_payoff_final = run.amort_post_near_payoff_final;
    let mut bills = std::mem::take(&mut run.bills);
    let mut bill_dates = std::mem::take(&mut run.bill_dates);
    let mut deferred_carried_after = std::mem::take(&mut run.deferred_carried_after);
    let mut next_bill_carried_after = std::mem::take(&mut run.next_bill_carried_after);
    let mut at_end_carried_after = std::mem::take(&mut run.at_end_carried_after);
    let mut is_io_bill = std::mem::take(&mut run.is_io_bill);
    let mut bill_reopen_due_floor = std::mem::take(&mut run.bill_reopen_due_floor);
    let mut period_anchor_days = std::mem::take(&mut run.period_anchor_days);
    let mut dated_fees = std::mem::take(&mut run.dated_fees);
    let mut deposit_traces = std::mem::take(&mut run.deposit_traces);
    let mut accrual_lines = std::mem::take(&mut run.accrual_lines);
    let mut warnings = std::mem::take(&mut run.warnings);
    let mut modifications_records = std::mem::take(&mut run.modifications_records);
    let mut processed_fwd_refund = std::mem::take(&mut run.processed_fwd_refund);
    let mut amort_closing_deposits = std::mem::take(&mut run.amort_closing_deposits);
    let mut dsi_pre_freq_skip_done = std::mem::take(&mut run.dsi_pre_freq_skip_done);
    let mut dsi_wbp_closing_state = std::mem::take(&mut run.dsi_wbp_closing_state);
    let mut amort_prin_timeline_final = std::mem::take(&mut run.amort_prin_timeline_final);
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
    let apply_bal_mod_to_amort_np = |sched: &ScheduleState<'_, '_>, md: Ymd,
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
                    rate_overrides_m,
                    input.convention,
                    input.rounding_mode,
                    Some(effective_first_anchor),
                    &sched.anchor_schedule,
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

    let apply_amort_int_adjs_up_to = |sched: &mut ScheduleState<'_, '_>, up_to: Ymd,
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
                                      bills_ref: &mut [ServicingBill],
                                      bd_list: &[(Ymd, Ymd)],
                                      dc_list: &[i64],
                                      nb_list: &[i64],
                                      ae_list: &[i64],
                                      df_list: &[DatedFeeState],
                                      io_flags: &[bool],
                                      prin_tl: &[(Ymd, i64)],
                                      lines: &mut Vec<AccrualStretchLine>|
     -> Result<(), String> {
        while *a_idx < parsed_int_adjs.len() && parsed_int_adjs[*a_idx].0 <= up_to {
            let (adj_d, _, adj) = parsed_int_adjs[*a_idx];
            *a_idx += 1;
            if input.interest_adjustment_credit_to_principal && adj.amount_cents < 0 {
                // The credit can lower the balance, so charge interest up to its own day first (#283).
                apply_bal_mod_to_amort_np(sched, adj_d, 0, post_np, lines)?;
            }
            // No bill is left for a charge booked after the last due date, so the last bill asks it (#277).
            let last_bill = if adj.amount_cents > 0 && bd_list.last().is_some_and(|&(_, last)| last < adj_d) {
                bills_ref.last_mut()
            } else {
                None
            };
            if let Some((_, np_prin, np_int)) = post_np.as_mut() {
                let used_credit = adj.amount_cents.min((-*np_int).max(0));
                *np_int = checked_add_i64(*np_int, adj.amount_cents, "amortIntAdjCents")?;
                if let Some(b) = last_bill {
                    add_to_last_bill(b, adj.amount_cents - used_credit, 0)?;
                }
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
                        &sched.waived_skip_intervals,
                        adj_d,
                        schedule_start,
                        sched.opening_charged_through,
                        opening_stub_opt,
                        opening_split_opt,
        &sched.opening_prepaid_periods,
                        &sched.opening_prepaid_io,
                        &sched.opening_prepaid_io_orig_open,
                        initial_balance,
                        *open_int_rem,
                        fee_pushed_int,
                        io_credit,
                        bal_mods_as_of_snapshot,
                        total_paid_prin_r,
                        forg_prin,
                        *int_credit_to_prin,
                        sa_cents,
                        tot_cap_prin,
                        tot_sa_prin,
                        *int_credit,
                        &sched.principal_moves,
                        &sched.amort_refund_moves,
                        bills_ref,
                        bd_list,
                        dc_list,
                        nb_list,
                        ae_list,
                        sched.opening_deferred_int,
                        opening_next_bill_int,
                        opening_at_end_int,
                        df_list,
                        effective_base_rate_m,
                        rate_overrides_m,
                        input.convention,
                        input.rounding_mode,
                        effective_anchor_opt,
                        &sched.anchor_schedule,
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
                            sched.amort_refund_moves.push((adj_d, -spill));
                            sched.amort_int_credit_spilled_dates.insert(adj_d);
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
                if let Some(b) = last_bill {
                    add_to_last_bill(b, adj.amount_cents - off_credit, 0)?;
                } else {
                    *open_int_rem = checked_add_i64(*open_int_rem, adj.amount_cents - off_credit, "amortOpenInt")?;
                }
            }
        }
        Ok(())
    };

    let apply_amort_forgive_up_to = |sched: &mut ScheduleState<'_, '_>, up_to: Ymd,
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
                                     written_off_sb: &mut i64,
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
                                     df_list: &mut [DatedFeeState],
                                     lines: &mut Vec<AccrualStretchLine>|
     -> Result<(), String> {
        while *f_idx < forgive_events.len()
            && (forgive_events[*f_idx].0 < up_to
                || (forgive_events[*f_idx].0 == up_to
                    && (!skip_rem_on_cutoff || !forgive_events[*f_idx].5)))
        {
            let (fd, ch_idx, fp, fi, ff, f_rem) = forgive_events[*f_idx];
            *f_idx += 1;
            if *am_paid {
                continue;
            }
            apply_amort_int_adjs_up_to(sched, 
                fd, a_idx, open_int_rem, int_credit, running_prin, int_credit_to_prin, post_np,
                total_paid_prin_r, *fee_pushed_int, *io_credit, *forg_prin, *sa_cents,
                *tot_cap_prin, *tot_sa_prin, bills_ref, bd_list, dc_list, nb_list, ae_list,
                df_list, io_flags, prin_tl, lines,
            )?;
            if f_rem {
                let (q_prin, q_int, q_total) = if let Some((np_d, np_p, np_i)) = *post_np {
                    let stub = if fd > np_d && np_p > 0 {
                        accrue_across_rates_and_anchors(
                            np_p,
                            np_d,
                            fd,
                            effective_base_rate_m,
                            rate_overrides_m,
                            input.convention,
                            input.rounding_mode,
                            Some(effective_first_anchor),
                            &sched.anchor_schedule,
                            ppy_u32,
                            None,
                            None,
                        )?
                        .0
                    } else {
                        0
                    };
                    let ui = checked_add_i64(np_i, stub, "forgivenInterest")?;
                    let mut uf = 0i64;
                    for df in df_list.iter() {
                        if df.effective_date <= fd && df.waived_date.is_none_or(|w| fd < w) {
                            uf = checked_add_i64(uf, (df.amount_cents - df.paid_cents).max(0), "forgivenFees")?;
                        }
                    }
                    // #369: What is given up is what was owed: an interest credit that is still open has already lowered it.
                    (np_p, ui.max(0), checked_add_i64(checked_add_i64(np_p, ui, "tf")?.max(0), uf, "tf")?)
                } else {
                    let q = compute_amortized_payoff_as_of(
                        &sched.waived_skip_intervals,
                        fd,
                        schedule_start,
                        sched.opening_charged_through,
                        opening_stub_opt,
                        opening_split_opt,
        &sched.opening_prepaid_periods,
                        &sched.opening_prepaid_io,
                        &sched.opening_prepaid_io_orig_open,
                        initial_balance,
                        *open_int_rem,
                        *fee_pushed_int,
                        *io_credit,
                        bal_mods_as_of_snapshot,
                        total_paid_prin_r,
                        *forg_prin,
                        *int_credit_to_prin,
                        *sa_cents,
                        *tot_cap_prin,
                        *tot_sa_prin,
                        *int_credit,
                        &sched.principal_moves,
                        &sched.amort_refund_moves,
                        bills_ref,
                        bd_list,
                        dc_list,
                        nb_list,
                        ae_list,
                        sched.opening_deferred_int,
                        opening_next_bill_int,
                        opening_at_end_int,
                        df_list,
                        effective_base_rate_m,
                        rate_overrides_m,
                        input.convention,
                        input.rounding_mode,
                        effective_anchor_opt,
                        &sched.anchor_schedule,
                        ppy_u32,
                        &[],
                        &[],
                        None,
                    )?;
                    (q.real_rem_prin, q.total_unpaid_interest, q.payoff_total)
                };
                *forg_prin = checked_add_i64(*forg_prin, q_prin, "forgivenPrincipal")?;
                *forg_int = checked_add_i64(*forg_int, q_int, "forgivenInterest")?;
                if setup.small_balance_wo_change_idx == Some(ch_idx) {
                    *written_off_sb = checked_add_i64(*written_off_sb, q_total, "writtenOffSmallBalanceCents")?;
                } else {
                    *tot_forg = checked_add_i64(*tot_forg, q_total, "totalForgivenCents")?;
                }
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
                    sched.principal_moves.push((fd, -df_p));
                }
                *forg_prin = checked_add_i64(*forg_prin, df_p, "forgivenPrincipal")?;
                *forg_int = checked_add_i64(*forg_int, fi, "forgivenInterest")?;
                if df_p > 0 {
                    // The balance is lower from `fd` on, not from the last payment on (#283).
                    apply_bal_mod_to_amort_np(sched, fd, -df_p, post_np, lines)?;
                }
                if let Some((_, _, np_int)) = post_np.as_mut() {
                    *np_int = checked_sub_i64(*np_int, fi, "amortNpInt")?;
                } else if fi > 0 {
                    let off_open = fi.min(*open_int_rem);
                    *open_int_rem -= off_open;
                    let off_pushed = (fi - off_open).min(*fee_pushed_int);
                    *fee_pushed_int -= off_pushed;
                    let mut rem_fi = fi - off_open - off_pushed;
                    // An interest-only bill asks for interest only, so a missed one goes down by what is forgiven (#132).
                    let io_len = sched.io_end.saturating_sub(onboarding_unpaid_count);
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
                            *sched.io_taken_off.entry(b.bill_no).or_insert(0) += take;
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
    let apply_amort_cap_and_set_aside_up_to = |sched: &mut ScheduleState<'_, '_>, cutoff: Ymd,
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
                                               df_list: &mut [DatedFeeState],
                                               post_np: &mut Option<(Ymd, i64, i64)>,
                                               lines: &mut Vec<AccrualStretchLine>|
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
                // Ensure post-near-payoff interest is accrued up to `ev.eff` before capping interest (#283).
                apply_bal_mod_to_amort_np(sched, ev.eff, 0, post_np, lines)?;
                let mut rem_i = match amt {
                    AddToPrincipalAmount::All => i64::MAX,
                    AddToPrincipalAmount::Cents(c) => c,
                };
                if let Some((_, _, np_int)) = post_np.as_ref() {
                    rem_i = rem_i.min((*np_int).max(0));
                }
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
                    &mut sched.io_taken_off,
                );
                added_p = checked_add_i64(added_p, taken_cap, "amortCapInt")?;
                if let Some((_, _, np_int)) = post_np.as_mut() {
                    // Interest charged since the last due date is on no bill (#283).
                    let own = rem_i - taken_cap;
                    added_p = checked_add_i64(added_p, own, "amortCapInt")?;
                    *np_int = checked_sub_i64(*np_int, added_p, "amortNpInt")?;
                }
                if let AddToPrincipalAmount::Cents(c) = amt {
                    if added_p < c {
                        sched.agreement_warnings.push(ServicingWarning {
                            code: "ADD_TO_PRINCIPAL_CAPPED".into(),
                            id: None,
                            date: Some(ev.eff.to_iso()),
                            message: format!(
                                "ADD_TO_PRINCIPAL requested {}¢ interest on {}, but only {}¢ is available to capitalize.",
                                c, ev.eff, added_p
                            ),
                        });
                    }
                }
            }
            if let Some(f_amt) = ev.fees {
                let max_f = match f_amt {
                    AddToPrincipalAmount::All => i64::MAX,
                    AddToPrincipalAmount::Cents(c) => c,
                };
                let take_f = consume_dated_fees_up_to(df_list, ev.eff, max_f);
                if let AddToPrincipalAmount::Cents(c) = f_amt {
                    if take_f < c {
                        sched.agreement_warnings.push(ServicingWarning {
                            code: "ADD_TO_PRINCIPAL_CAPPED".into(),
                            id: None,
                            date: Some(ev.eff.to_iso()),
                            message: format!(
                                "ADD_TO_PRINCIPAL requested {}¢ fees on {}, but only {}¢ is available to capitalize.",
                                c, ev.eff, take_f
                            ),
                        });
                    }
                }
                added_p = checked_add_i64(added_p, take_f, "amortCapFees")?;
            }
            if added_p > 0 {
                *running_prin = checked_add_i64(*running_prin, added_p, "runningLoanPrincipalCents")?;
                *tot_cap_prin = checked_add_i64(*tot_cap_prin, added_p, "totalCapitalizedPrincipal")?;
                sched.principal_moves.push((ev.eff, added_p));
                apply_bal_mod_to_amort_np(sched, ev.eff, added_p, post_np, lines)?;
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
                sched.principal_moves.push((ev.eff, -sa_p));
                apply_bal_mod_to_amort_np(sched, ev.eff, -sa_p, post_np, lines)?;
                *sa_cents = checked_add_i64(*sa_cents, sa_p, "setAsideCents")?;
                *tot_sa_prin = checked_add_i64(*tot_sa_prin, sa_p, "totalSetAsideFromPrin")?;
            }
            let mut rem_si = ev.interest_cents;
            if rem_si > 0 {
                // Ensure post-near-payoff interest is accrued up to `ev.eff` before setting aside interest (#283).
                apply_bal_mod_to_amort_np(sched, ev.eff, 0, post_np, lines)?;
                if let Some((_, _, np_int)) = post_np.as_ref() {
                    rem_si = rem_si.min((*np_int).max(0));
                }
            }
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
                    Some((onboarding_unpaid_count, sched.io_end)),
                    &mut sched.io_taken_off,
                );
                taken_si = checked_add_i64(taken_si, taken_b, "setAsideInt")?;
                if let Some((_, _, np_int)) = post_np.as_mut() {
                    taken_si = rem_si;
                    *np_int = checked_sub_i64(*np_int, taken_si, "amortNpInt")?;
                }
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
        parsed_int_adjs,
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
            .chain(frequency_events.iter().map(|e| e.eff))
            // After the last due date interest runs by the day, so a refund has to see a balance changed before it (#283).
            .chain(
                bal_mods_as_of_snapshot
                    .iter()
                    .map(|&(d, _)| d)
                    .filter(|&d| bill_dates.last().is_some_and(|&(_, last)| d > last)),
            ),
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
                    .filter(|f| f.5 && setup.small_balance_wo_change_idx != Some(f.1) && f.0 >= paid_on && f.0 < rf.eff)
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
    let try_close_amort_by_credit_on = |sched: &ScheduleState<'_, '_>, cd: Ymd,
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
                    np_p, np_d, cd, effective_base_rate_m, rate_overrides_m,
                    input.convention, input.rounding_mode, Some(effective_first_anchor),
                    &sched.anchor_schedule, ppy_u32, None, None,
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
                    np_p, np_d, cd, effective_base_rate_m, rate_overrides_m,
                    input.convention, input.rounding_mode, Some(effective_first_anchor),
                    &sched.anchor_schedule, ppy_u32, Some(lines),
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
            &sched.waived_skip_intervals,
            cd,
            schedule_start,
            sched.opening_charged_through,
            opening_stub_opt,
            opening_split_opt,
        &sched.opening_prepaid_periods,
            &sched.opening_prepaid_io,
            &sched.opening_prepaid_io_orig_open,
            initial_balance,
            *open_int_rem,
            *fee_pushed_int,
            *io_credit,
            bal_mods_as_of_snapshot,
            total_paid_prin_r,
            forg_prin,
            int_credit_to_prin,
            *sa_cents,
            tot_cap_prin,
            tot_sa_prin,
            *int_credit,
            &sched.principal_moves,
            &sched.amort_refund_moves,
            bills_ref,
            bd_list,
            dc_list,
            nb_list,
            ae_list,
            sched.opening_deferred_int,
            opening_next_bill_int,
            opening_at_end_int,
            df_list,
            effective_base_rate_m,
            rate_overrides_m,
            input.convention,
            input.rounding_mode,
            effective_anchor_opt,
            &sched.anchor_schedule,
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
            &sched.waived_skip_intervals,
            cd,
            schedule_start,
            sched.opening_charged_through,
            opening_stub_opt,
            opening_split_opt,
        &sched.opening_prepaid_periods,
            &sched.opening_prepaid_io,
            &sched.opening_prepaid_io_orig_open,
            initial_balance,
            *open_int_rem,
            *fee_pushed_int,
            *io_credit,
            bal_mods_as_of_snapshot,
            total_paid_prin_r,
            forg_prin,
            int_credit_to_prin,
            *sa_cents,
            tot_cap_prin,
            tot_sa_prin,
            *int_credit,
            &sched.principal_moves,
            &sched.amort_refund_moves,
            bills_ref,
            bd_list,
            dc_list,
            nb_list,
            ae_list,
            sched.opening_deferred_int,
            opening_next_bill_int,
            opening_at_end_int,
            df_list,
            effective_base_rate_m,
            rate_overrides_m,
            input.convention,
            input.rounding_mode,
            effective_anchor_opt,
            &sched.anchor_schedule,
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
    // The last bill falls due with all that is still owed that day, as it was listed until then.
    // Only the interest since that day stays off the bills (#141, #277).
    let ask_the_rest_on_last_bill = |sched: &mut ScheduleState<'_, '_>,
                                     day: Ymd,
                                     paid_off: bool,
                                     post_np: Option<(Ymd, i64, i64)>,
                                     settled: bool,
                                     reopened_on: Option<Ymd>,
                                     running_prin: i64,
                                     sa_cents: i64,
                                     open_int_rem: &mut i64,
                                     fee_pushed_int: &mut i64,
                                     io_credit: i64,
                                     int_credit: i64,
                                     total_paid_prin_r: i64,
                                     forg_prin: i64,
                                     int_credit_to_prin: i64,
                                     tot_cap_prin: i64,
                                     tot_sa_prin: i64,
                                     b_list: &mut [ServicingBill],
                                     bd_list: &[(Ymd, Ymd)],
                                     dc_list: &[i64],
                                     nb_list: &[i64],
                                     ae_list: &[i64],
                                     df_list: &[DatedFeeState],
                                     io_flags: &[bool],
                                     prin_tl: &[(Ymd, i64)]|
     -> Result<(), String> {
        let Some(last) = bd_list.last().map(|&(_, due)| due).filter(|&due| due <= day) else {
            return Ok(());
        };
        if sched.last_bill_asked_on == Some(last) {
            return Ok(());
        }
        sched.last_bill_asked_on = Some(last);
        if (paid_off && post_np.is_none_or(|(_, p, i)| p <= 0 && i <= 0))
            || last < schedule_start
            || (running_prin <= 0 && sa_cents <= 0 && post_np.is_none_or(|(_, _, i)| i <= 0))
        {
            return Ok(());
        }
        let fees_on = |b: &ServicingBill| {
            if input.fees_count_toward_delinquency {
                (b.scheduled_fees_cents - b.paid_fees_cents).max(0)
            } else {
                0
            }
        };
        let (owed, owed_prin) = if let Some((np_d, np_prin, np_int)) = post_np {
            let since = accrue_across_rates_and_anchors(
                np_prin, np_d, last, effective_base_rate_m, rate_overrides_m, input.convention, input.rounding_mode,
                effective_anchor_opt, &sched.anchor_schedule, ppy_u32, None, None,
            )?.0;
            let prin = checked_add_i64(np_prin, sa_cents, "lastBillPrincipal")?;
            (
                checked_add_i64(prin, checked_add_i64(np_int, since, "lastBillInterest")?, "lastBillOwed")?,
                prin,
            )
        } else {
            let q = compute_amortized_payoff_as_of(
                &sched.waived_skip_intervals, last, schedule_start, sched.opening_charged_through, opening_stub_opt,
                opening_split_opt, &sched.opening_prepaid_periods, &sched.opening_prepaid_io, &sched.opening_prepaid_io_orig_open, initial_balance, *open_int_rem, *fee_pushed_int, io_credit,
                bal_mods_as_of_snapshot, total_paid_prin_r, forg_prin, int_credit_to_prin, sa_cents, tot_cap_prin, tot_sa_prin,
                int_credit, &sched.principal_moves, &sched.amort_refund_moves, b_list, bd_list, dc_list, nb_list, ae_list,
                sched.opening_deferred_int, opening_next_bill_int, opening_at_end_int, df_list, effective_base_rate_m,
                rate_overrides_m, input.convention, input.rounding_mode, effective_anchor_opt, &sched.anchor_schedule, ppy_u32,
                io_flags, prin_tl, None,
            )?;
            (
                q.payoff_total - sum_unpaid_fees_at(last, b_list, bd_list, df_list)?,
                checked_add_i64(q.effective_rem_prin, sa_cents, "lastBillPrincipal")?,
            )
        };
        // A payoff closed the bills before the last one: what it left on them is not asked any more.
        let asking: Vec<&ServicingBill> = b_list
            .iter()
            .zip(bd_list)
            .filter(|&(_, &(_, due))| !settled || due == last || reopened_on.is_some_and(|rd| due > rd))
            .map(|(b, _)| b)
            .collect();
        let asked: i64 = asking
            .iter()
            .map(|b| (b.remaining_due_cents - fees_on(b)).max(0))
            .fold(0i64, i64::saturating_add);
        let asked_prin: i64 = asking
            .iter()
            .map(|b| {
                (b.scheduled_principal_cents - b.paid_principal_cents)
                    .clamp(0, (b.remaining_due_cents - fees_on(b)).max(0))
            })
            .fold(0i64, i64::saturating_add);
        let room = (owed - asked).max(0);
        let prin = (owed_prin - asked_prin).clamp(0, room);
        let int = if post_np.is_some() {
            room - prin
        } else {
            let off_open = (room - prin).min((*open_int_rem).max(0));
            *open_int_rem -= off_open;
            let off_pushed = (room - prin - off_open).min((*fee_pushed_int).max(0));
            *fee_pushed_int -= off_pushed;
            off_open + off_pushed
        };
        sched.last_due_changes.clear();
        if let Some(b) = b_list.last_mut() {
            add_to_last_bill(b, int, prin)?;
            sched.last_due_changes.push((b_list.len() - 1, prin, 0));
        }
        if post_np.is_some() && owed >= asked {
            // Interest that these bills ask and a late payment already covered is principal by now.
            let mut short = (owed_prin - asked_prin - prin).max(0);
            for (k, b) in b_list.iter_mut().enumerate().rev() {
                let moved = short.min((b.scheduled_interest_cents - b.paid_interest_cents).clamp(0, b.remaining_due_cents.max(0)));
                if moved > 0 {
                    b.scheduled_interest_cents -= moved;
                    b.scheduled_principal_cents = checked_add_i64(b.scheduled_principal_cents, moved, "lastDuePrincipal")?;
                    sched.last_due_changes.push((k, 0, moved));
                    short -= moved;
                }
            }
        }
        Ok(())
    };

    let run_amort_lifecycle_day = |d: Ymd, mut sched: &mut ScheduleState<'_, '_>, __ref_am_mod_idx: &mut usize, __ref_am_forgive_idx: &mut usize, __ref_am_int_adj_idx: &mut usize, __ref_am_cap_idx: &mut usize, __ref_am_sa_idx: &mut usize, __ref_re_age_idx: &mut usize, __ref_modify_idx: &mut usize, __ref_frequency_idx: &mut usize, __ref_live_recalc_idx: &mut usize, __ref_live_recalc_occurred: &mut bool, __ref_running_loan_principal: &mut i64, __ref_amort_paid_off: &mut bool, __ref_amort_settled_on: &mut Option<Ymd>, __ref_paid_off_date: &mut Option<Ymd>, __ref_settled_on_any: &mut Option<Ymd>, __ref_reopened_on_any: &mut Option<Ymd>, __ref_total_paid_prin_running: &mut i64, __ref_amort_forgiven_prin: &mut i64, __ref_amort_forgiven_int: &mut i64, __ref_amort_int_credit_to_prin: &mut i64, __ref_amort_opening_int_remaining: &mut i64, __ref_amort_opening_prin_reclass: &mut i64, __ref_amort_unapplied_int_credit: &mut i64, __ref_amort_fee_pushed_int: &mut i64, __ref_amort_io_overpaid_credit: &mut i64, __ref_amort_post_near_payoff: &mut Option<(Ymd, i64, i64)>, mut amort_prin_timeline: &mut Vec<(Ymd, i64)>, __ref_opening_deferred_int: &mut i64, __ref_set_aside_cents: &mut i64, __ref_total_capitalized_principal_cents: &mut i64, __ref_total_set_aside_from_principal_cents: &mut i64, __ref_total_set_aside_from_interest_cents: &mut i64, __ref_total_forgiven_cents: &mut i64, __ref_written_off_small_balance_cents: &mut i64, __ref_amort_unmatched_refund_prin: &mut i64, __ref_total_overpayment_cents: &mut i64, __ref_unused_interest_credit_cents: &mut i64, __ref_active_regular_pmt: &mut i64, __ref_active_sm_pair: &mut [u8; 2], __ref_post_last_bill_anchor: &mut u8, mut bills: &mut Vec<ServicingBill>, mut bill_dates: &mut Vec<(Ymd, Ymd)>, mut bill_reopen_due_floor: &mut Vec<Option<Ymd>>, mut deferred_carried_after: &mut Vec<i64>, mut next_bill_carried_after: &mut Vec<i64>, mut at_end_carried_after: &mut Vec<i64>, mut period_anchor_days: &mut Vec<u8>, mut is_io_bill: &mut Vec<bool>, mut dated_fees: &mut Vec<DatedFeeState>, mut accrual_lines: &mut Vec<AccrualStretchLine>, mut deposit_traces: &mut Vec<DepositAllocationTrace>, mut modifications_records: &mut Vec<ServicingModificationRecord>, mut warnings: &mut Vec<ServicingWarning>| -> Result<(), String> {
        let mut am_mod_idx = *__ref_am_mod_idx;
        let mut am_forgive_idx = *__ref_am_forgive_idx;
        let mut am_int_adj_idx = *__ref_am_int_adj_idx;
        let mut am_cap_idx = *__ref_am_cap_idx;
        let mut am_sa_idx = *__ref_am_sa_idx;
        let mut re_age_idx = *__ref_re_age_idx;
        let mut modify_idx = *__ref_modify_idx;
        let mut frequency_idx = *__ref_frequency_idx;
        let mut live_recalc_idx = *__ref_live_recalc_idx;
        let mut live_recalc_occurred = *__ref_live_recalc_occurred;
        let mut running_loan_principal = *__ref_running_loan_principal;
        let mut amort_paid_off = *__ref_amort_paid_off;
        let mut amort_settled_on = *__ref_amort_settled_on;
        let mut paid_off_date = *__ref_paid_off_date;
        let mut settled_on_any = *__ref_settled_on_any;
        let mut reopened_on_any = *__ref_reopened_on_any;
        let mut total_paid_prin_running = *__ref_total_paid_prin_running;
        let mut amort_forgiven_prin = *__ref_amort_forgiven_prin;
        let mut amort_forgiven_int = *__ref_amort_forgiven_int;
        let mut amort_int_credit_to_prin = *__ref_amort_int_credit_to_prin;
        let mut amort_opening_int_remaining = *__ref_amort_opening_int_remaining;
        let mut amort_opening_prin_reclass = *__ref_amort_opening_prin_reclass;
        let mut amort_unapplied_int_credit = *__ref_amort_unapplied_int_credit;
        let mut amort_fee_pushed_int = *__ref_amort_fee_pushed_int;
        let mut amort_io_overpaid_credit = *__ref_amort_io_overpaid_credit;
        let mut amort_post_near_payoff = *__ref_amort_post_near_payoff;
        let mut opening_deferred_int = *__ref_opening_deferred_int;
        let mut set_aside_cents = *__ref_set_aside_cents;
        let mut total_capitalized_principal_cents = *__ref_total_capitalized_principal_cents;
        let mut total_set_aside_from_principal_cents = *__ref_total_set_aside_from_principal_cents;
        let mut total_set_aside_from_interest_cents = *__ref_total_set_aside_from_interest_cents;
        let mut total_forgiven_cents = *__ref_total_forgiven_cents;
        let mut written_off_small_balance_cents = *__ref_written_off_small_balance_cents;
        let mut amort_unmatched_refund_prin = *__ref_amort_unmatched_refund_prin;
        let mut total_overpayment_cents = *__ref_total_overpayment_cents;
        let mut unused_interest_credit_cents = *__ref_unused_interest_credit_cents;
        let mut active_regular_pmt = *__ref_active_regular_pmt;
        let mut active_sm_pair = *__ref_active_sm_pair;
        let mut post_last_bill_anchor = *__ref_post_last_bill_anchor;
        #[allow(clippy::redundant_closure_call)]
        let __lifecycle_res: Result<(), String> = (|| {
            if bill_dates.last().is_some_and(|&(_, last)| last < d) {
                ask_the_rest_on_last_bill(
                    sched, d, amort_paid_off, amort_post_near_payoff, amort_paid_off || amort_settled_on.is_some(), reopened_on_any,
                    running_loan_principal, set_aside_cents,
                    &mut amort_opening_int_remaining, &mut amort_fee_pushed_int, amort_io_overpaid_credit, amort_unapplied_int_credit,
                    total_paid_prin_running, amort_forgiven_prin, amort_int_credit_to_prin, total_capitalized_principal_cents,
                    total_set_aside_from_principal_cents, bills, bill_dates, deferred_carried_after, next_bill_carried_after,
                    at_end_carried_after, dated_fees, is_io_bill, amort_prin_timeline,
                )?;
            }
            let agreements_before = (modify_idx, frequency_idx);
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
                apply_bal_mod_to_amort_np(sched, md, amt, &mut amort_post_near_payoff, accrual_lines)?;
                if amt > 0 && running_loan_principal > 0 {
                    let was_po = amort_paid_off || amort_settled_on.is_some() && running_loan_principal == amt;
                    let po_prev = amort_settled_on.or(paid_off_date);
                    amort_paid_off = false;
                    paid_off_date = None;
                    if was_po {
                        if let Some(sd) = po_prev {
                            settled_on_any = settled_on_any.or(Some(sd));
                            reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                            unused_interest_credit_cents = 0;
                            sched.advance_payments.remove(&md);
                            rebuild_reopened_bills_after_payoff(
                                sd, md, amt, 0, true, false, active_regular_pmt,
                                input.billing_model, input.convention, input.rounding_mode,
                                use_anchor_for_conv, effective_first_anchor,
                                effective_base_rate_m, rate_overrides_m, &sched.anchor_schedule,
                                period_anchor_days, &sched.period_freqs, &sched.period_sm_pairs, sched.active_freq,
                                active_sm_pair, false, bills, bill_dates,
                                deposit_traces, bill_reopen_due_floor, rate_timeline,
                            )?;
                            sched.bills_reopened = true;
                        }
                    }
                }
            }
            let prev_p_lc = running_loan_principal;
            apply_amort_forgive_up_to(sched, 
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
                &mut written_off_small_balance_cents,
                &mut amort_paid_off,
                &mut paid_off_date,
                &mut amort_post_near_payoff,
                bills,
                bill_dates,
                deferred_carried_after,
                next_bill_carried_after,
                at_end_carried_after,
                is_io_bill,
                amort_prin_timeline,
                dated_fees,
                accrual_lines,
            )?;
            if amort_paid_off && amort_settled_on.is_none() {
                amort_settled_on = paid_off_date;
            }
            apply_amort_int_adjs_up_to(sched, 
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
                bills,
                bill_dates,
                deferred_carried_after,
                next_bill_carried_after,
                at_end_carried_after,
                dated_fees,
                is_io_bill,
                amort_prin_timeline,
                accrual_lines,
            )?;
            let _ = try_close_amort_by_credit_on(sched, 
                d, &mut running_loan_principal, total_paid_prin_running,
                &mut amort_opening_int_remaining, &mut amort_fee_pushed_int,
                &mut amort_io_overpaid_credit, amort_forgiven_prin, amort_int_credit_to_prin,
                &mut set_aside_cents, total_capitalized_principal_cents,
                total_set_aside_from_principal_cents, &mut amort_unapplied_int_credit,
                &mut unused_interest_credit_cents, &mut amort_paid_off, &mut paid_off_date,
                &mut amort_settled_on, &mut amort_post_near_payoff, bills, bill_dates,
                deferred_carried_after, next_bill_carried_after, at_end_carried_after,
                dated_fees, is_io_bill, amort_prin_timeline, accrual_lines, warnings,
            )?;
            apply_amort_cap_and_set_aside_up_to(sched, 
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
                bills,
                bill_dates,
                dated_fees,
                &mut amort_post_near_payoff,
                accrual_lines,
            )?;
            if running_loan_principal != prev_p_lc {
                amort_prin_timeline.push((d, running_loan_principal));
                earliest_lc_d = Some(earliest_lc_d.map_or(d, |e| e.min(d)));
            }
            if let Some(cd) = earliest_lc_d {
                let reclass_lc = sched.refresh_io_bills(
                    amort_prin_timeline,
                    Some(cd),
                    true,
                    bills,
                    bill_dates,
                    deferred_carried_after,
                    next_bill_carried_after,
                    at_end_carried_after,
                    is_io_bill,
                    period_anchor_days,
                )?;
                apply_io_reclass(
                    reclass_lc,
                    &mut amort_fee_pushed_int,
                    &mut amort_io_overpaid_credit,
                )?;
            }
            sched.apply_re_age_up_to(
                d,
                &mut re_age_idx,
                bills,
                bill_dates,
                deferred_carried_after,
                next_bill_carried_after,
                at_end_carried_after,
                period_anchor_days,
                is_io_bill,
                warnings,
                post_last_bill_anchor,
                active_sm_pair,
            )?;
            let paid_before_lr = if input.billing_model == BillingModel::Amortized
                && live_recalc_idx < live_recalc_batches.len()
                && bills.iter().zip(bill_dates.iter()).any(|(b, &(_, bd))| bd > d && b.total_paid_cents > 0)
                && (set_aside_events.iter().any(|e| e.eff <= d)
                    || add_to_principal_events.iter().any(|e| e.eff <= d)
                    || forgive_events.iter().any(|e| e.0 <= d && e.2 > 0)
                    || sched.amort_int_credit_spilled_dates.iter().any(|&sd| sd <= d)
                    || !sched.amort_paid_ahead.is_empty())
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
                sched.apply_live_recalc_up_to(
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
                        future_unpaid_dated_fees: 0,
                        future_opening_int: 0,
                        future_int_credit: 0,
                        dsi_carry: None,
                    },
                    bills,
                    bill_dates,
                    deferred_carried_after,
                    next_bill_carried_after,
                    at_end_carried_after,
                    period_anchor_days,
                    is_io_bill,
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
                        bills,
                        bill_dates,
                        deposit_traces,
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
            while modify_idx < modify_events.len()
                && modify_events[modify_idx].eff <= d
                && amort_paid_off
            {
                sched.modify_settled[modify_idx] = true;
                modify_idx += 1;
            }
            if modify_idx < modify_events.len()
                && modify_events[modify_idx].eff <= d
                && !sched.modify_settled[modify_idx]
                && !amort_paid_off
            {
                let q_pre = compute_amortized_payoff_as_of(
                    &sched.waived_skip_intervals,
                    d,
                    schedule_start,
                    sched.opening_charged_through,
                    opening_stub_opt,
                    opening_split_opt,
        &sched.opening_prepaid_periods,
                    &sched.opening_prepaid_io,
                    &sched.opening_prepaid_io_orig_open,
                    initial_balance,
                    amort_opening_int_remaining,
                    amort_fee_pushed_int,
                    amort_io_overpaid_credit,
                    bal_mods_as_of_snapshot,
                    total_paid_prin_running,
                    amort_forgiven_prin,
                    amort_int_credit_to_prin,
                    set_aside_cents,
                    total_capitalized_principal_cents,
                    total_set_aside_from_principal_cents,
                    amort_unapplied_int_credit,
                    &sched.principal_moves,
                    &sched.amort_refund_moves,
                    bills,
                    bill_dates,
                    deferred_carried_after,
                    next_bill_carried_after,
                    at_end_carried_after,
                    sched.opening_deferred_int,
                    opening_next_bill_int,
                    opening_at_end_int,
                    dated_fees,
                    effective_base_rate_m,
                    rate_overrides_m,
                    input.convention,
                    input.rounding_mode,
                    effective_anchor_opt,
                    &sched.anchor_schedule,
                    ppy_u32,
                    is_io_bill,
                    amort_prin_timeline,
                    if amort_post_near_payoff.is_some() { None } else { Some(&mut accrual_lines) },
                )?;
                // A near payoff has settled the interest up to its own day: only what came since is unpaid.
                // What it paid on the bills replaced now stays paid for those days (it is taken off again below).
                let unpaid_since = match amort_post_near_payoff {
                    Some((np_d, np_p, np_i)) => {
                        // All unpaid interest is in `np_i`, also what an earlier agreement or skip left waiting.
                        match bill_dates.iter().rposition(|&(_, due)| due <= d) {
                            Some(li) => {
                                for waiting in [
                                    &mut *deferred_carried_after,
                                    &mut *next_bill_carried_after,
                                    &mut *at_end_carried_after,
                                ] {
                                    if let Some(w) = waiting.get_mut(li) {
                                        *w = 0;
                                    }
                                }
                            }
                            None => {
                                opening_deferred_int = 0;
                                sched.opening_deferred_int = 0;
                                sched.opening_next_bill_int = 0;
                                sched.opening_at_end_int = 0;
                            }
                        }
                        let since = if d > np_d && np_p > 0 {
                            accrue_across_rates_and_anchors(
                                np_p,
                                np_d,
                                d,
                                effective_base_rate_m,
                                rate_overrides_m,
                                input.convention,
                                input.rounding_mode,
                                effective_anchor_opt,
                                &sched.anchor_schedule,
                                ppy_u32,
                                None,
                                None,
                            )?
                            .0
                        } else {
                            0
                        };
                        let on_replaced: i64 = bills
                            .iter()
                            .zip(bill_dates.iter())
                            .filter(|(_, &(_, due))| due > d)
                            .map(|(b, _)| b.paid_interest_cents)
                            .fold(0i64, i64::saturating_add);
                        checked_add_i64(
                            checked_add_i64(np_i, since, "amortPreModifyStub")?,
                            on_replaced,
                            "amortPreModifyStub",
                        )?
                    }
                    None => q_pre.stub_earned,
                };
                if amort_post_near_payoff.is_some()
                    && modify_events[modify_idx].past_due_bills == ModifyPastDueBillsRule::Clear
                {
                    // An overdue bill still shows interest for its whole period. That is not owed: the interest runs by the day.
                    for (b, _) in bills
                        .iter_mut()
                        .zip(bill_dates.iter())
                        .filter(|(b, &(_, due))| due <= d && b.remaining_due_cents > 0)
                    {
                        let billed = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                        b.scheduled_interest_cents -= billed;
                        b.scheduled_principal_cents =
                            checked_add_i64(b.scheduled_principal_cents, billed, "amortModifyClearPrin")?;
                    }
                }
                if unpaid_since > 0 {
                    amort_opening_int_remaining = checked_add_i64(
                        amort_opening_int_remaining,
                        unpaid_since,
                        "amortPreModifyStub",
                    )?;
                }
            }
            if let Some(agreed) = modify_events.get(modify_idx).map(|e| e.eff).filter(|&e| e <= d) {
                let (to_interest, to_principal, unnamed_to_prin) = release_payments_on_replaced_bills(
                    agreed,
                    running_loan_principal,
                    Some(amort_opening_int_remaining),
                    Some(&mut sched.opening_prepaid_periods),
                    bills,
                    bill_dates,
                    deposit_traces,
                    &mut sched.bill_gap_credits,
                    &mut total_overpayment_cents,
                )?;
                if sched.opening_charged_through.is_some_and(|ct| ct > agreed) {
                    sched.opening_charged_through = Some(agreed);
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
                    if amort_post_near_payoff.is_some() {
                        apply_bal_mod_to_amort_np(
                            sched,
                            agreed,
                            -to_principal,
                            &mut amort_post_near_payoff,
                            accrual_lines,
                        )?;
                    }
                }
                if running_loan_principal == 0
                    && set_aside_cents == 0
                    && amort_opening_int_remaining <= 0
                    && amort_post_near_payoff.is_none()
                    && sum_unpaid_fees_at(agreed, bills, bill_dates, dated_fees)? == 0
                {
                    amort_paid_off = true;
                    paid_off_date = paid_off_date.or(Some(agreed));
                    amort_settled_on = amort_settled_on.or(Some(agreed));
                    drop_bill_fees_after_payoff(bills, bill_dates, agreed, input.fees_count_toward_delinquency);
                }
            }
            let moved_before = (
                total_capitalized_principal_cents,
                total_set_aside_from_principal_cents,
                total_set_aside_from_interest_cents,
                total_forgiven_cents,
            );
            sched.apply_modify_up_to(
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
                bills,
                bill_dates,
                deferred_carried_after,
                next_bill_carried_after,
                at_end_carried_after,
                period_anchor_days,
                is_io_bill,
                modifications_records,
                &mut post_last_bill_anchor,
                &mut active_sm_pair,
            )?;
            if amort_post_near_payoff.is_some() {
                // The agreement also changes the balance that has run by the day since the near payoff.
                let added = checked_sub_i64(
                    total_capitalized_principal_cents,
                    moved_before.0,
                    "amortModifyNpAdded",
                )?;
                let to_prin = checked_sub_i64(
                    added,
                    checked_sub_i64(
                        total_set_aside_from_principal_cents,
                        moved_before.1,
                        "amortModifyNpSaPrin",
                    )?,
                    "amortModifyNpToPrin",
                )?;
                let off_int = checked_add_i64(
                    checked_add_i64(
                        added,
                        checked_sub_i64(
                            total_set_aside_from_interest_cents,
                            moved_before.2,
                            "amortModifyNpSaInt",
                        )?,
                        "amortModifyNpOffInt",
                    )?,
                    checked_sub_i64(
                        total_forgiven_cents,
                        moved_before.3,
                        "amortModifyNpForg",
                    )?,
                    "amortModifyNpOffInt",
                )?;
                if to_prin != 0 || off_int != 0 {
                    apply_bal_mod_to_amort_np(sched, d, to_prin, &mut amort_post_near_payoff, accrual_lines)?;
                    if let Some((_, _, np_int)) = amort_post_near_payoff.as_mut() {
                        *np_int = checked_sub_i64(*np_int, off_int, "amortModifyNpInt")?;
                    }
                }
                if amort_post_near_payoff.is_some_and(|(_, p, i)| p == 0 && i <= 0)
                    && running_loan_principal == 0
                    && set_aside_cents == 0
                    && sum_unpaid_fees_at(d, bills, bill_dates, dated_fees)? == 0
                {
                    amort_paid_off = true;
                    paid_off_date = paid_off_date.or(Some(d));
                    amort_settled_on = amort_settled_on.or(Some(d));
                    drop_bill_fees_after_payoff(bills, bill_dates, d, input.fees_count_toward_delinquency);
                }
            }
            sched.opening_deferred_int = opening_deferred_int;
            sched.sm_pair = active_sm_pair;
            while frequency_idx < frequency_events.len()
                && frequency_events[frequency_idx].eff <= d
                && amort_paid_off
            {
                frequency_idx += 1;
            }
            if let Some(agreed) = frequency_events
                .get(frequency_idx)
                .map(|e| e.eff)
                .filter(|&e| e <= d && !amort_paid_off)
            {
                let any_replaced_paid = bills
                    .iter()
                    .zip(bill_dates.iter())
                    .any(|(b, &(_, dd))| dd > agreed && b.total_paid_cents > 0)
                    || sched.opening_prepaid_periods.iter().any(|&(_, dd, _, pi)| dd > agreed && pi > 0);
                let earliest_drained_ps = sched.opening_prepaid_periods
                    .iter()
                    .filter(|&&(_, dd, _, _)| dd > agreed)
                    .map(|&(ps, _, _, _)| ps)
                    .min();
                sched.paid_month_cut = sched
                    .opening_prepaid_periods
                    .iter()
                    .find(|&&(ps, dd, _, _)| ps <= agreed && agreed < dd)
                    .map(|&(ps, _, balance, _)| (ps, balance));
                let mut q_pre_stub = if any_replaced_paid && amort_post_near_payoff.is_none() && !amort_paid_off {
                    compute_amortized_payoff_as_of(
                        &sched.waived_skip_intervals,
                        agreed,
                        schedule_start,
                        sched.opening_charged_through,
                        opening_stub_opt,
                        opening_split_opt,
                        &sched.opening_prepaid_periods,
                        &sched.opening_prepaid_io,
                        &sched.opening_prepaid_io_orig_open,
                        initial_balance,
                        amort_opening_int_remaining,
                        amort_fee_pushed_int,
                        amort_io_overpaid_credit,
                        bal_mods_as_of_snapshot,
                        total_paid_prin_running,
                        amort_forgiven_prin,
                        amort_int_credit_to_prin,
                        set_aside_cents,
                        total_capitalized_principal_cents,
                        total_set_aside_from_principal_cents,
                        amort_unapplied_int_credit,
                        &sched.principal_moves,
                        &sched.amort_refund_moves,
                        bills,
                        bill_dates,
                        deferred_carried_after,
                        next_bill_carried_after,
                        at_end_carried_after,
                        sched.opening_deferred_int,
                        opening_next_bill_int,
                        opening_at_end_int,
                        dated_fees,
                        effective_base_rate_m,
                        rate_overrides_m,
                        input.convention,
                        input.rounding_mode,
                        effective_anchor_opt,
                        &sched.anchor_schedule,
                        ppy_u32,
                        is_io_bill,
                        amort_prin_timeline,
                        None,
                    )?
                    .stub_earned
                } else {
                    0
                };
                let replaced_fees_and_int: i64 = bills
                    .iter()
                    .zip(bill_dates.iter())
                    .filter(|(_, &(_, dd))| dd > agreed)
                    .map(|(b, _)| b.paid_fees_cents.saturating_add(b.paid_interest_cents))
                    .fold(0i64, i64::saturating_add);
                if amort_post_near_payoff.is_none()
                    && !amort_paid_off
                    && q_pre_stub > 0
                    && replaced_fees_and_int
                        > running_loan_principal.saturating_add(amort_opening_int_remaining.max(0))
                {
                    amort_opening_int_remaining = checked_add_i64(
                        amort_opening_int_remaining,
                        q_pre_stub,
                        "amortFreqClosingStub",
                    )?;
                    q_pre_stub = 0;
                }
                let (np_on_replaced, np_int_avail) = match amort_post_near_payoff {
                    Some((_, _, np_i)) => {
                        let on_rep: i64 = bills
                            .iter()
                            .zip(bill_dates.iter())
                            .filter(|(_, &(_, dd))| dd > agreed)
                            .map(|(b, _)| b.paid_interest_cents)
                            .fold(0i64, i64::saturating_add);
                        (on_rep, np_i.max(0))
                    }
                    None => (0, 0),
                };
                let freq_open_int = checked_add_i64(
                    checked_add_i64(amort_opening_int_remaining, np_on_replaced, "amortFreqOpenInt")?,
                    np_int_avail,
                    "amortFreqOpenInt",
                )?;
                let (to_interest, to_principal, unnamed_to_prin) = release_payments_on_replaced_bills(
                    agreed,
                    running_loan_principal,
                    Some(freq_open_int),
                    Some(&mut sched.opening_prepaid_periods),
                    bills,
                    bill_dates,
                    deposit_traces,
                    &mut sched.bill_gap_credits,
                    &mut total_overpayment_cents,
                )?;
                if sched.opening_charged_through.is_some_and(|ct| ct > agreed) {
                    sched.opening_charged_through = Some(earliest_drained_ps.unwrap_or(agreed));
                }
                amort_opening_prin_reclass = checked_add_i64(
                    amort_opening_prin_reclass,
                    unnamed_to_prin,
                    "amortOpeningPrinReclass",
                )?;
                let off_on_rep = to_interest.min(np_on_replaced);
                let rem_to_int = to_interest - off_on_rep;
                let off_open = rem_to_int.min(amort_opening_int_remaining.max(0));
                amort_opening_int_remaining -= off_open;
                let off_np_int = rem_to_int - off_open;
                running_loan_principal -= to_principal;
                total_paid_prin_running =
                    checked_add_i64(total_paid_prin_running, to_principal, "totalPaidPrincipalCents")?;
                if to_principal > 0 {
                    amort_prin_timeline.push((agreed, running_loan_principal));
                }
                if amort_post_near_payoff.is_some() {
                    if to_principal > 0 {
                        apply_bal_mod_to_amort_np(
                            sched,
                            agreed,
                            -to_principal,
                            &mut amort_post_near_payoff,
                            accrual_lines,
                        )?;
                    }
                    if off_np_int > 0 {
                        if let Some((_, _, np_i)) = amort_post_near_payoff.as_mut() {
                            *np_i = checked_sub_i64(*np_i, off_np_int, "amortFreqNpInt")?;
                        }
                    }
                    if amort_post_near_payoff.is_some_and(|(_, p, i)| p == 0 && i <= 0)
                        && running_loan_principal == 0
                        && set_aside_cents == 0
                        && sum_unpaid_fees_at(agreed, bills, bill_dates, dated_fees)? == 0
                    {
                        amort_paid_off = true;
                        paid_off_date = paid_off_date.or(Some(agreed));
                        amort_settled_on = amort_settled_on.or(Some(agreed));
                        drop_bill_fees_after_payoff(bills, bill_dates, agreed, input.fees_count_toward_delinquency);
                    }
                } else if running_loan_principal == 0
                    && set_aside_cents == 0
                    && amort_opening_int_remaining <= 0
                    && sum_unpaid_fees_at(agreed, bills, bill_dates, dated_fees)? == 0
                {
                    amort_paid_off = true;
                    paid_off_date = paid_off_date.or(Some(agreed));
                    amort_settled_on = amort_settled_on.or(Some(agreed));
                    drop_bill_fees_after_payoff(bills, bill_dates, agreed, input.fees_count_toward_delinquency);
                }
                if any_replaced_paid && q_pre_stub > 0 && amort_post_near_payoff.is_none() && !amort_paid_off {
                    let first_ps = bill_dates
                        .iter()
                        .take_while(|&&(_, dd)| dd <= agreed)
                        .last()
                        .map(|&(_, dd)| dd)
                        .or(sched.opening_charged_through)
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
                        let stub_after = sched.cut_month(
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
                                &sched.anchor_schedule,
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
            if sched.apply_frequency_up_to(
                d,
                false,
                &mut frequency_idx,
                running_loan_principal,
                &mut amort_opening_int_remaining,
                Some(&mut opening_deferred_int),
                set_aside_cents,
                None,
                &mut active_regular_pmt,
                bills,
                bill_dates,
                deferred_carried_after,
                next_bill_carried_after,
                at_end_carried_after,
                period_anchor_days,
                is_io_bill,
                &mut post_last_bill_anchor,
                &mut active_sm_pair,
            )? {
                sched.opening_deferred_int = opening_deferred_int;
                sched.sm_pair = active_sm_pair;
            }
            sched.paid_month_cut = None;
            // The bills of a new agreement carry what is owed (#278).
            if (modify_idx, frequency_idx) != agreements_before && amort_post_near_payoff.is_some() {
                sched.bills_reopened = true;
            }
            Ok(())
        })();
        *__ref_am_mod_idx = am_mod_idx;
        *__ref_am_forgive_idx = am_forgive_idx;
        *__ref_am_int_adj_idx = am_int_adj_idx;
        *__ref_am_cap_idx = am_cap_idx;
        *__ref_am_sa_idx = am_sa_idx;
        *__ref_re_age_idx = re_age_idx;
        *__ref_modify_idx = modify_idx;
        *__ref_frequency_idx = frequency_idx;
        *__ref_live_recalc_idx = live_recalc_idx;
        *__ref_live_recalc_occurred = live_recalc_occurred;
        *__ref_running_loan_principal = running_loan_principal;
        *__ref_amort_paid_off = amort_paid_off;
        *__ref_amort_settled_on = amort_settled_on;
        *__ref_paid_off_date = paid_off_date;
        *__ref_settled_on_any = settled_on_any;
        *__ref_reopened_on_any = reopened_on_any;
        *__ref_total_paid_prin_running = total_paid_prin_running;
        *__ref_amort_forgiven_prin = amort_forgiven_prin;
        *__ref_amort_forgiven_int = amort_forgiven_int;
        *__ref_amort_int_credit_to_prin = amort_int_credit_to_prin;
        *__ref_amort_opening_int_remaining = amort_opening_int_remaining;
        *__ref_amort_opening_prin_reclass = amort_opening_prin_reclass;
        *__ref_amort_unapplied_int_credit = amort_unapplied_int_credit;
        *__ref_amort_fee_pushed_int = amort_fee_pushed_int;
        *__ref_amort_io_overpaid_credit = amort_io_overpaid_credit;
        *__ref_amort_post_near_payoff = amort_post_near_payoff;
        *__ref_opening_deferred_int = opening_deferred_int;
        *__ref_set_aside_cents = set_aside_cents;
        *__ref_total_capitalized_principal_cents = total_capitalized_principal_cents;
        *__ref_total_set_aside_from_principal_cents = total_set_aside_from_principal_cents;
        *__ref_total_set_aside_from_interest_cents = total_set_aside_from_interest_cents;
        *__ref_total_forgiven_cents = total_forgiven_cents;
        *__ref_written_off_small_balance_cents = written_off_small_balance_cents;
        *__ref_amort_unmatched_refund_prin = amort_unmatched_refund_prin;
        *__ref_total_overpayment_cents = total_overpayment_cents;
        *__ref_unused_interest_credit_cents = unused_interest_credit_cents;
        *__ref_active_regular_pmt = active_regular_pmt;
        *__ref_active_sm_pair = active_sm_pair;
        *__ref_post_last_bill_anchor = post_last_bill_anchor;
        __lifecycle_res
    };

    let mut dep_queue = init_dep_queue(indexed_deposits);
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
                run_amort_lifecycle_day(d, sched, &mut am_mod_idx, &mut am_forgive_idx, &mut am_int_adj_idx, &mut am_cap_idx, &mut am_sa_idx, &mut re_age_idx, &mut modify_idx, &mut frequency_idx, &mut live_recalc_idx, &mut live_recalc_occurred, &mut running_loan_principal, &mut amort_paid_off, &mut amort_settled_on, &mut paid_off_date, &mut settled_on_any, &mut reopened_on_any, &mut total_paid_prin_running, &mut amort_forgiven_prin, &mut amort_forgiven_int, &mut amort_int_credit_to_prin, &mut amort_opening_int_remaining, &mut amort_opening_prin_reclass, &mut amort_unapplied_int_credit, &mut amort_fee_pushed_int, &mut amort_io_overpaid_credit, &mut amort_post_near_payoff, &mut amort_prin_timeline, &mut opening_deferred_int, &mut set_aside_cents, &mut total_capitalized_principal_cents, &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents, &mut total_forgiven_cents, &mut written_off_small_balance_cents, &mut amort_unmatched_refund_prin, &mut total_overpayment_cents, &mut unused_interest_credit_cents, &mut active_regular_pmt, &mut active_sm_pair, &mut post_last_bill_anchor, &mut bills, &mut bill_dates, &mut bill_reopen_due_floor, &mut deferred_carried_after, &mut next_bill_carried_after, &mut at_end_carried_after, &mut period_anchor_days, &mut is_io_bill, &mut dated_fees, &mut accrual_lines, &mut deposit_traces, &mut modifications_records, &mut warnings)?;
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
                ask_the_rest_on_last_bill(
                    sched, ref_d, amort_paid_off, amort_post_near_payoff, amort_paid_off || amort_settled_on.is_some(), reopened_on_any,
                    running_loan_principal, set_aside_cents,
                    &mut amort_opening_int_remaining, &mut amort_fee_pushed_int, amort_io_overpaid_credit, amort_unapplied_int_credit,
                    total_paid_prin_running, amort_forgiven_prin, amort_int_credit_to_prin, total_capitalized_principal_cents,
                    total_set_aside_from_principal_cents, &mut bills, &bill_dates, &deferred_carried_after, &next_bill_carried_after,
                    &at_end_carried_after, &dated_fees, &is_io_bill, &amort_prin_timeline,
                )?;
                let was_paid_off = amort_paid_off
                    || (running_loan_principal == 0 && set_aside_cents == 0 && amort_post_near_payoff.is_some_and(|(_, p, i)| p == 0 && i <= 0))
                    || (running_loan_principal == 0 && set_aside_cents == 0 && bills.is_empty() && amort_opening_int_remaining <= 0);
                // Refunds of one payoff that follow one another are one refund: the bills carry all of it (#279).
                let due_unpaid = bills.iter().zip(bill_dates.iter()).any(|(b, &(_, d))| d <= ref_d && b.remaining_due_cents > 0);
                let goes_on = refund_chain.filter(|chain| {
                    !was_paid_off
                        && !due_unpaid
                        && chain.changes_seen == am_mod_idx
                        && !amort_lifecycle_dates.iter().any(|&d| chain.last_refund <= d && d < ref_d)
                        && bill_dates.last().is_some_and(|&(_, d)| d > ref_d)
                });
                let (prev_last_unpaid_p, prev_last_unpaid_i) = bills
                    .last()
                    .map_or((0, 0), |b| {
                        (
                            (b.scheduled_principal_cents - b.paid_principal_cents).max(0),
                            (b.scheduled_interest_cents - b.paid_interest_cents).max(0),
                        )
                    });
                let nsc_rf = sched.non_slice_credits_for(&bills);
                sync_bill_payment_slices_to_totals(&mut bills, &mut deposit_traces, &nsc_rf);
                let rf_out = apply_cash_refund_event(
                    input,
                    rf_ev.eff,
                    &rf_ev.refund,
                    rf_ev.linked_dep_id.as_deref(),
                    rf_ev.adhoc_dep,
                    was_paid_off || goes_on.is_some(),
                    running_loan_principal,
                    &mut total_refunded_cents,
                    &mut total_overpayment_cents,
                    &mut deposit_traces,
                    &mut bills,
                    &bill_dates,
                    &mut bill_reopen_due_floor,
                    &mut dated_fees,
                    &mut sched.bill_gap_credits,
                )?;
                sched.principal_beyond_bills(ref_d, -rf_out.rev_prin_on_top);
                let (mut rev_prin, mut rev_int) = (rf_out.rev_prin, rf_out.rev_int);
                reconcile_refund_against_interest_credit_traces(
                    &mut deposit_traces,
                    &mut bills,
                    &mut rev_prin,
                    &mut rev_int,
                )?;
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
                if rf_out.rev_gap_pushed_int != 0 {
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
                        unused_interest_credit_cents = 0;
                    }
                    refund_chain = if was_paid_off {
                        Some(RefundChain {
                            paid_off_on: po_prev.unwrap_or(ref_d),
                            last_refund: ref_d,
                            changes_seen: am_mod_idx,
                            interest: rev_int,
                        })
                    } else if let Some(chain) = goes_on {
                        let since = accrue_across_rates_and_anchors(
                            running_loan_principal, chain.last_refund, ref_d, effective_base_rate_m, rate_overrides_m,
                            input.convention, input.rounding_mode, effective_anchor_opt,
                            &sched.anchor_schedule, ppy_u32, None, None,
                        )?.0;
                        let owed = checked_add_i64(
                            checked_add_i64(chain.interest, since, "amortRefundChainInt")?,
                            rev_int,
                            "amortRefundChainInt",
                        )?;
                        Some(RefundChain { last_refund: ref_d, interest: owed, ..chain })
                    } else {
                        None
                    };
                    running_loan_principal = checked_add_i64(running_loan_principal, rev_prin, "amortRefundPrin")?;
                    if rev_prin > total_paid_prin_running {
                        amort_unmatched_refund_prin = checked_add_i64(
                            amort_unmatched_refund_prin,
                            rev_prin - total_paid_prin_running,
                            "amortUnmatchedRefundPrin",
                        )?;
                    }
                    total_paid_prin_running = (total_paid_prin_running - rev_prin).max(0);
                    let mut resplit_dp = 0i64;
                    if !was_paid_off && goes_on.is_none() {
                        resplit_dp = resplit_amortized_future_bills_after_refund(
                            input,
                            ref_d,
                            &mut bills,
                            &bill_dates,
                            &mut deposit_traces,
                        )?;
                        if resplit_dp != 0 {
                            running_loan_principal = checked_sub_i64(
                                running_loan_principal,
                                resplit_dp,
                                "amortResplitPrin",
                            )?
                            .max(0);
                            total_paid_prin_running = checked_add_i64(
                                total_paid_prin_running,
                                resplit_dp,
                                "amortResplitPaidPrin",
                            )?
                            .max(0);
                        }
                    }
                    if rev_prin > 0 || resplit_dp != 0 {
                        amort_prin_timeline.push((ref_d, running_loan_principal));
                    }
                    if rev_prin > 0 {
                        if refund_chain.is_some() {
                            sched.principal_moves.push((ref_d, rev_prin));
                        } else {
                            let absorbed = move_refunded_principal(
                                ref_d,
                                rf_out.rev_prin_on_top,
                                &mut sched.amort_paid_ahead,
                                &mut sched.amort_refund_moves,
                            );
                            if absorbed > 0
                                && live_recalc_occurred
                                && !amort_paid_off
                                && amort_post_near_payoff.is_none()
                                && bill_dates.iter().any(|&(_, d)| d > ref_d)
                            {
                                sched.apply_one_recalc_batch(
                                    LiveRecalcBatch {
                                        ev_date: ref_d,
                                        recalc_payment: false,
                                        first_due_override: None,
                                        scra_reduction: None,
                                        only_if_reopened: false,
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
                            let reclass_rf = sched.refresh_io_bills(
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
                                np_p, np_d, ref_d, effective_base_rate_m, rate_overrides_m,
                                input.convention, input.rounding_mode, effective_anchor_opt,
                                &sched.anchor_schedule, ppy_u32, None, None,
                            )?.0
                        } else {
                            0
                        };
                        amort_post_near_payoff = Some((
                            ref_d.max(np_d),
                            checked_add_i64(np_p, rev_prin, "amortRefundNpPrin")?,
                            checked_add_i64(checked_add_i64(np_i, acc, "amortRefundNpInt")?, rev_int, "amortRefundNpInt")?,
                        ));
                        // The refund opened the bills that payment had covered (#278).
                        if rev_prin > 0 && bill_dates.last().is_some_and(|&(_, last)| ref_d < last) {
                            sched.bills_reopened = true;
                        }
                    } else if bills.is_empty() {
                    // #349: Paid-off AMORTIZED handoff reopened by standalone ad-hoc refund.
                    let reopened_int = checked_add_i64(
                        amort_opening_int_remaining,
                        rev_int,
                        "amortAdhocReopenInt",
                    )?;
                    amort_opening_int_remaining = 0;
                    amort_post_near_payoff = Some((ref_d, running_loan_principal, reopened_int));
                } else if unbilled_rev_int > 0 {
                        amort_opening_int_remaining = checked_add_i64(amort_opening_int_remaining, unbilled_rev_int, "amortRefundOpenInt")?;
                    }
                    if let Some(chain) = refund_chain {
                        let (open_prin, open_int) = match amort_post_near_payoff {
                            _ if was_paid_off => (rev_prin, rev_int),
                            Some((_, np_p, np_i)) => (np_p, np_i.max(0)),
                            None => (running_loan_principal, chain.interest.max(0)),
                        };
                        rebuild_reopened_bills_after_payoff(
                            chain.paid_off_on, ref_d, open_prin, open_int, false,
                            sched.paid_ahead_for_refund(rf_ev.linked_dep_id.as_deref()), active_regular_pmt,
                            input.billing_model, input.convention, input.rounding_mode,
                            use_anchor_for_conv, effective_first_anchor,
                            effective_base_rate_m, rate_overrides_m, &sched.anchor_schedule,
                            &period_anchor_days, &sched.period_freqs, &sched.period_sm_pairs, sched.active_freq,
                            active_sm_pair, false, &mut bills, &bill_dates,
                            &mut deposit_traces, &mut bill_reopen_due_floor, rate_timeline,
                        )?;
                        sched.bills_reopened = true;
                    } else if reopened_on_any.is_some()
                        && !due_unpaid
                        && bill_dates.iter().any(|&(_, d)| d > ref_d)
                        && bills
                            .iter()
                            .zip(bill_dates.iter())
                            .filter(|(_, &(_, d))| d > ref_d)
                            .all(|(b, _)| b.total_paid_cents == 0)
                    {
                        if let Some((_, np_p, np_i)) = amort_post_near_payoff {
                            rebuild_reopened_bills_after_payoff(
                                po_prev.unwrap_or(ref_d),
                                ref_d,
                                np_p,
                                np_i,
                                false,
                                sched.paid_ahead_for_refund(rf_ev.linked_dep_id.as_deref()),
                                active_regular_pmt,
                                input.billing_model,
                                input.convention,
                                input.rounding_mode,
                                use_anchor_for_conv,
                                effective_first_anchor,
                                effective_base_rate_m,
                                rate_overrides_m,
                                &sched.anchor_schedule,
                                &period_anchor_days,
                                &sched.period_freqs,
                                &sched.period_sm_pairs,
                                sched.active_freq,
                                active_sm_pair,
                                false,
                                &mut bills,
                                &bill_dates,
                                &mut deposit_traces,
                                &mut bill_reopen_due_floor,
                                rate_timeline,
                            )?;
                            sched.bills_reopened = true;
                        }
                    } else if !bills.is_empty()
                        && bill_dates.last().is_some_and(|&(_, ld)| ref_d >= ld)
                    {
                        apply_post_maturity_amort_refund_to_bills(
                            ref_d,
                            reopened_on_any,
                            running_loan_principal,
                            rev_prin,
                            rev_int,
                            rf_out.rev_prin_on_top,
                            unbilled_rev_int,
                            prev_last_unpaid_p,
                            prev_last_unpaid_i,
                            &mut bills,
                            &mut bill_reopen_due_floor,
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
        refund_chain = None;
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
                apply_bal_mod_to_amort_np(sched, md, amt, &mut amort_post_near_payoff, &mut accrual_lines)?;
                if amt > 0 && running_loan_principal > 0 {
                    let was_po = amort_paid_off || amort_settled_on.is_some() && running_loan_principal == amt;
                    let po_prev = amort_settled_on.or(paid_off_date);
                    amort_paid_off = false;
                    paid_off_date = None;
                    if was_po {
                        if let Some(sd) = po_prev {
                            settled_on_any = settled_on_any.or(Some(sd));
                            reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                            unused_interest_credit_cents = 0;
                            sched.advance_payments.remove(&md);
                            rebuild_reopened_bills_after_payoff(
                                sd, md, amt, 0, true, false, active_regular_pmt,
                                input.billing_model, input.convention, input.rounding_mode,
                                use_anchor_for_conv, effective_first_anchor,
                                effective_base_rate_m, rate_overrides_m, &sched.anchor_schedule,
                                &period_anchor_days, &sched.period_freqs, &sched.period_sm_pairs, sched.active_freq,
                                active_sm_pair, false, &mut bills, &bill_dates,
                                &mut deposit_traces, &mut bill_reopen_due_floor, rate_timeline,
                            )?;
                            sched.bills_reopened = true;
                        }
                    }
                }
            }
            if let Some(bm_d) = earliest_bm_date {
                let reclass_bm = sched.refresh_io_bills(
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
        apply_amort_forgive_up_to(sched, 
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
            &mut written_off_small_balance_cents,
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
            &mut accrual_lines,
        )?;
        if amort_paid_off && amort_settled_on.is_none() {
            amort_settled_on = paid_off_date;
        }
        apply_amort_cap_and_set_aside_up_to(sched, 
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
            &mut amort_post_near_payoff,
            &mut accrual_lines,
        )?;
        if running_loan_principal != prin_before_changes {
            amort_prin_timeline.push((*eff, running_loan_principal));
            let reclass_sd = sched.refresh_io_bills(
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
        sched.apply_re_age_up_to(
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

        if applied_now && net_cash > 0 {
            sched.snapshot_recalc_balance_before_payments(
                *eff,
                live_recalc_idx,
                running_loan_principal,
                amort_opening_int_remaining.max(0),
                None,
                &bills,
                &bill_dates,
            )?;
        }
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
        apply_amort_int_adjs_up_to(sched, 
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
            &mut bills,
            &bill_dates,
            &deferred_carried_after,
            &next_bill_carried_after,
            &at_end_carried_after,
            &dated_fees,
            &is_io_bill,
            &amort_prin_timeline,
            &mut accrual_lines,
        )?;
        if running_loan_principal != prin_before_ia {
            amort_prin_timeline.push((*eff, running_loan_principal));
            let reclass_ia = sched.refresh_io_bills(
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
        let _ = try_close_amort_by_credit_on(sched, 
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

        ask_the_rest_on_last_bill(
            sched, *eff, amort_paid_off, amort_post_near_payoff, amort_paid_off || amort_settled_on.is_some(), reopened_on_any,
            running_loan_principal, set_aside_cents,
            &mut amort_opening_int_remaining, &mut amort_fee_pushed_int, amort_io_overpaid_credit, amort_unapplied_int_credit,
            total_paid_prin_running, amort_forgiven_prin, amort_int_credit_to_prin, total_capitalized_principal_cents,
            total_set_aside_from_principal_cents, &mut bills, &bill_dates, &deferred_carried_after, &next_bill_carried_after,
            &at_end_carried_after, &dated_fees, &is_io_bill, &amort_prin_timeline,
        )?;
        // Today's payment goes to the bills as they are after today's changes (#98, #134, #280).
        if !amort_paid_off && amort_post_near_payoff.is_none() {
            let before: Vec<_> = bills
                .iter()
                .map(|b| (b.scheduled_interest_cents, b.scheduled_principal_cents, b.paid_interest_cents, b.paid_principal_cents, b.paid_fees_cents))
                .collect();
            let rebuilt = sched.rebuild_before_payments(
                *eff,
                &mut live_recalc_idx,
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
            if rebuilt {
                let principal_before_interest = input.allocation_strategy == AllocationStrategy::CustomOrder
                    && default_waterfall.iter().position(|b| b == "PRINCIPAL")
                        < default_waterfall.iter().position(|b| b == "INTEREST");
                let (net_dp, unnamed_dp) = reconcile_amort_paid_ahead_after_prin_move(
                    *eff,
                    &before,
                    input.fees_count_toward_delinquency,
                    principal_before_interest,
                    &mut bills,
                    &bill_dates,
                    &mut deposit_traces,
                    &mut total_overpayment_cents,
                )?;
                amort_opening_prin_reclass =
                    checked_add_i64(amort_opening_prin_reclass, unnamed_dp, "amortOpeningPrinReclass")?;
                if net_dp != 0 {
                    running_loan_principal = (running_loan_principal - net_dp).max(0);
                    total_paid_prin_running = (total_paid_prin_running + net_dp).max(0);
                    amort_prin_timeline.push((*eff, running_loan_principal));
                }
            }
        }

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
                    rate_overrides_m,
                    input.convention,
                    input.rounding_mode,
                    Some(effective_first_anchor),
                    &sched.anchor_schedule,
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
            let mut dep_prin_bills = 0i64;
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
            let np_rem_before: Vec<i64> = bills.iter().map(|b| b.remaining_due_cents).collect();
            let np_parts: Vec<&str> = active_buckets.iter().map(String::as_str).filter(|p| *p != "FEES").collect();
            let pays_bills_in_order = !is_principal_only && bill_dates.last().is_some_and(|&(_, last)| *eff > last);
            let mut np_split_done = false;
            for bucket in &active_buckets {
                if remaining <= 0 {
                    break;
                }
                match bucket.as_str() {
                    "INTEREST" | "PRINCIPAL" if pays_bills_in_order => {
                        if np_split_done {
                            continue;
                        }
                        np_split_done = true;
                        let (pi, pp, put) = split_after_last_due(
                            &bills,
                            &bill_dates,
                            *eff,
                            &np_parts,
                            input.waterfall_scope != Some(WaterfallScope::AllDueBills),
                            remaining,
                            np_int - amort_np_waiting,
                            np_prin,
                        );
                        np_int -= pi;
                        np_prin -= pp;
                        remaining -= pi + pp;
                        dep_int = checked_add_i64(dep_int, pi, "depositInterestCents")?;
                        let aside = if np_prin == 0 && np_parts.contains(&"PRINCIPAL") {
                            remaining.min(set_aside_cents)
                        } else {
                            0
                        };
                        set_aside_cents -= aside;
                        remaining -= aside;
                        dep_prin = checked_add_i64(dep_prin, pp + aside, "depositPrincipalCents")?;
                        put_on_bills(&mut bills, &put, &dep.id, *eff, &mut touched, &mut bill_allocs)?;
                    }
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
                        dep_prin_bills = checked_add_i64(dep_prin_bills, pp, "depositPrincipalCents")?;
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
            if !is_principal_only && !pays_bills_in_order && sched.bills_reopened {
                // The bills of a reopened loan carry what is owed, so this payment covers them in order (#278).
                let order = match input.allocation_strategy {
                    AllocationStrategy::Lifo => {
                        let (mut due_now, future): (Vec<usize>, Vec<usize>) = (0..bills.len())
                            .filter(|&i| bills[i].remaining_due_cents > 0)
                            .partition(|&i| bill_dates[i].1 <= *eff);
                        due_now.reverse();
                        due_now.extend(future);
                        due_now
                    }
                    _ => {
                        let excess_to_prin = match dep.excess_to {
                            Some(DepositExcessPolicy::Principal) => true,
                            Some(DepositExcessPolicy::NextBills) => false,
                            None => input.convert_excess_to_principal,
                        };
                        bills_covered(&bills, &bill_dates, *eff, excess_to_prin)
                    }
                };
                let unwound_ci = sched.unwind_same_day_fee_gaps(*eff, &mut bills);
                amort_fee_pushed_int = amort_fee_pushed_int.saturating_sub(unwound_ci).max(0);
                let mut cash = checked_add_i64(dep_int, dep_prin, "reopenedBillBudgetCents")?.max(0);
                let mut put: Vec<(usize, i64, i64)> = Vec::with_capacity(order.len());
                for &i in &order {
                    let b = &bills[i];
                    let take = cash.min(b.remaining_due_cents);
                    let pi = take.min((b.scheduled_interest_cents - b.paid_interest_cents).max(0));
                    let pp = (take - pi).min((b.scheduled_principal_cents - b.paid_principal_cents).max(0));
                    cash -= pi + pp;
                    put.push((i, pi, pp));
                }
                put_on_bills(&mut bills, &put, &dep.id, *eff, &mut touched, &mut bill_allocs)?;
                let fees_on_bills: i64 = bill_allocs.iter().map(|a| a.allocated_fees_cents).sum();
                sched.credit_dated_fee_gaps(
                    &dep.id,
                    *eff,
                    net_cash,
                    if fees_only(dep) { 0 } else { (dep_fees - fees_on_bills).max(0) },
                    0,
                    &np_rem_before,
                    &order,
                    &mut bills,
                    &bill_dates,
                )?;
            } else if !is_principal_only && !pays_bills_in_order {
                spread_amort_np_payment_onto_due_bills(
                    *eff,
                    &dep.id,
                    dep_int.max(0),
                    dep_prin_bills,
                    &mut bills,
                    &bill_dates,
                    &mut touched,
                    &mut bill_allocs,
                )?;
            }
            total_paid_prin_running =
                checked_add_i64(total_paid_prin_running, dep_prin, "totalPaidPrincipalCents")?;
            running_loan_principal = np_prin;
            if dep_prin > 0 {
                amort_prin_timeline.push((*eff, running_loan_principal));
            }
            let prin_on_due_bills: i64 = bill_allocs
                .iter()
                .filter(|a| Ymd::parse(&a.due_date).is_some_and(|d| d <= *eff))
                .map(|a| a.allocated_principal_cents)
                .sum();
            sched.principal_beyond_bills(*eff, (dep_prin - prin_on_due_bills).max(0));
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
            &sched.waived_skip_intervals,
            *eff,
            schedule_start,
            sched.opening_charged_through,
            opening_stub_opt,
            opening_split_opt,
        &sched.opening_prepaid_periods,
            &sched.opening_prepaid_io,
            &sched.opening_prepaid_io_orig_open,
            initial_balance,
            amort_opening_int_remaining,
            amort_fee_pushed_int,
            amort_io_overpaid_credit,
            bal_mods_as_of_snapshot,
            total_paid_prin_running,
            amort_forgiven_prin,
            amort_int_credit_to_prin,
            set_aside_cents,
            total_capitalized_principal_cents,
            total_set_aside_from_principal_cents,
            amort_unapplied_int_credit,
            &sched.principal_moves,
            &sched.amort_refund_moves,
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
            rate_overrides_m,
            input.convention,
            input.rounding_mode,
            effective_anchor_opt,
            &sched.anchor_schedule,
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
            calc_origination_fee_rebate(input, start, bill_dates.iter().map(|&(_, d)| d), *eff)?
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
            sched.principal_beyond_bills(*eff, dep_prin);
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
        // The last open bill also collects principal that a late fee pushed off earlier bills, shown in its interest:
        // no later bill still carries principal then, whatever `covered_prin` says (ADR 0005). An agreement of the
        // same day comes after the payment and gives what is left bills of its own.
        let planned_anew_today = live_recalc_batches.iter().skip(live_recalc_idx).any(|b| b.ev_date == *eff)
            || modify_events.iter().skip(modify_idx).any(|e| e.eff == *eff);
        let covers_last_open_bill = !planned_anew_today
            && bills
                .iter()
                .zip(bill_dates.iter())
                .filter(|(b, &(_, due_y))| due_y > *eff && b.remaining_due_cents > 0)
                .count()
                <= usize::from(due_open_bills == 0);
        let near_payoff = pays("PRINCIPAL")
            && net_cash >= near_payoff_need
            && (net_cash > covered_open || covered_prin >= near_payoff_need || covers_last_open_bill);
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
            // Bills are paid one at a time after the last due date too, as they are on it (#281).
            let mut per_bill_put: Option<Vec<(usize, i64, i64)>> = None;
            if !near_payoff {
                let parts: Vec<&str> = order.iter().copied().filter(|p| *p != "FEES").collect();
                let fees_at = order.iter().position(|p| *p == "FEES");
                if fees_at == Some(0) {
                    remaining = after_parts.min(fees_owed.max(0));
                    after_parts -= remaining;
                }
                let (i, p, put) = split_after_last_due(
                    &bills,
                    &bill_dates,
                    *eff,
                    &parts,
                    input.waterfall_scope != Some(WaterfallScope::AllDueBills),
                    after_parts,
                    payoff_on_eff.total_unpaid_interest - waiting,
                    payoff_on_eff.effective_rem_prin + set_aside_cents,
                );
                int_due = i;
                dep_prin = p;
                after_parts -= i + p;
                if fees_at.is_some_and(|k| k > 0) {
                    remaining = after_parts.min(fees_owed.max(0));
                    after_parts -= remaining;
                }
                per_bill_put = Some(put);
                order.clear();
            }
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
            let io_credit_before = amort_io_overpaid_credit;
            amort_io_overpaid_credit = 0;
            if near_payoff && !after_last_due {
                // An interest credit lowers the interest of the due bills first, as in an ordinary payment (#50, #172).
                for (b, _) in bills
                    .iter_mut()
                    .zip(bill_dates.iter())
                    .filter(|(b, &(_, d))| d <= *eff && b.remaining_due_cents > 0)
                {
                    let i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                    let credit = amort_unapplied_int_credit.max(0).min(i_rem);
                    b.scheduled_interest_cents -= credit;
                    b.scheduled_principal_cents =
                        checked_add_i64(b.scheduled_principal_cents, credit, "schedPrin")?;
                    amort_unapplied_int_credit -= credit;
                }
            }
            amort_unapplied_int_credit = 0;
            total_paid_prin_running =
                checked_add_i64(total_paid_prin_running, dep_prin_total, "totalPaidPrincipalCents")?;
            running_loan_principal = rem_prin_after;
            if dep_prin_total > 0 {
                amort_prin_timeline.push((*eff, running_loan_principal));
            }
            amort_post_near_payoff = Some((*eff, rem_prin_after, rem_int_after));
            sched.bills_reopened = false;
            amort_closing_deposits.push(dep.id.clone());
            // Issue #73.1: Spread near-payoff interest & principal onto due bills so paid/remaining stay conserved!
            // Subtract IO overpaid credit already moved onto bills earlier (avoid double-counting, F3-2441).
            let io_credit_already_on_bills = (io_credit_before - unearned_applied).max(0);
            let np_rem_before: Vec<i64> = bills.iter().map(|b| b.remaining_due_cents).collect();
            let unwound_ci = sched.unwind_same_day_fee_gaps(*eff, &mut bills);
            amort_fee_pushed_int = amort_fee_pushed_int.saturating_sub(unwound_ci).max(0);
            if let Some(put) = per_bill_put {
                put_on_bills(&mut bills, &put, &dep.id, *eff, &mut touched, &mut bill_allocs)?;
            } else {
                spread_amort_np_payment_onto_due_bills(
                    *eff,
                    &dep.id,
                    dep_int_cash,
                    (dep_prin - io_credit_already_on_bills).max(0),
                    &mut bills,
                    &bill_dates,
                    &mut touched,
                    &mut bill_allocs,
                )?;
            }
            if near_payoff && bill_dates.last().is_some_and(|&(_, last)| last > *eff) {
                // What a fee took of this payment is still owed, but no due bill is late for it (#48, L-2): the next one asks for it.
                let due: Vec<usize> = (0..bills.len()).filter(|&i| bill_dates[i].1 <= *eff).collect();
                let fees_on_bills: i64 = bill_allocs
                    .iter()
                    .map(|a| a.allocated_fees_cents)
                    .fold(0i64, i64::saturating_add);
                sched.credit_dated_fee_gaps(
                    &dep.id,
                    *eff,
                    net_cash,
                    (dep_fees - fees_on_bills).max(0),
                    0,
                    &np_rem_before,
                    &due,
                    &mut bills,
                    &bill_dates,
                )?;
            }
            let unbilled_stub = if after_last_due && payoff_on_eff.stub_earned > 0 {
                let put_int: i64 = bill_allocs
                    .iter()
                    .map(|a| a.allocated_interest_cents)
                    .fold(0i64, i64::saturating_add);
                payoff_on_eff
                    .stub_earned
                    .saturating_sub(dep_int_cash.saturating_sub(put_int).max(0))
                    .max(0)
            } else {
                0
            };
            if let Some(&(_, last_due)) = bill_dates
                .last()
                .filter(|&&(_, ld)| unbilled_stub > 0 && *eff > ld)
            {
                accrual_lines.push(AccrualStretchLine {
                    from_date: last_due.to_iso(),
                    to_date: eff.to_iso(),
                    days: crate::calendar::days_across_anchors(
                        last_due,
                        *eff,
                        input.convention,
                        effective_anchor_opt,
                        &sched.anchor_schedule,
                    ),
                    principal_cents: payoff_on_eff.payoff_accrual_principal_cents,
                    annual_rate_bps: (rate_timeline.effective_rate_at(*eff) + 50) / 100,
                    annual_rate_pct: Some(
                        (rate_timeline.effective_rate_at(*eff) as f64) / 10_000.0,
                    ),
                    convention: input.convention,
                    interest_cents: unbilled_stub,
                    note: Some("Amortized post-near-payoff accrual".into()),
                });
            }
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

            // #141: Money that `applyTo` keeps from what is still owed is left over, as in every other branch.
            let prin_on_due_bills: i64 = bill_allocs
                .iter()
                .filter(|a| Ymd::parse(&a.due_date).is_some_and(|d| d <= *eff))
                .map(|a| a.allocated_principal_cents)
                .sum();
            sched.principal_beyond_bills(*eff, (dep_prin - prin_on_due_bills).max(0));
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
                sched.amort_paid_ahead.push((*eff, -pp));
            }
            total_paid_prin_running =
                checked_add_i64(total_paid_prin_running, dep_prin, "totalPaidPrincipalCents")?;
            running_loan_principal = (running_loan_principal - dep_prin).max(0);
            if dep_prin > 0 {
                amort_prin_timeline.push((*eff, running_loan_principal));
                let reclass_po = sched.refresh_io_bills(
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
            sched.principal_beyond_bills(*eff, dep_prin);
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

        // #381 Point 11: Unwind any same-day fee/added-interest gap credits before allocating a subsequent
        // regular deposit so split payments on one day match a single combined payment.
        let unwound_ci = sched.unwind_same_day_fee_gaps(*eff, &mut bills);
        amort_fee_pushed_int = amort_fee_pushed_int.saturating_sub(unwound_ci).max(0);

        // Pay dated fees owed on or before `eff` when FEES precedes PRINCIPAL (exact waterfall order, #33, #319 Point 7).
        let fees_first = active_buckets.first().is_some_and(|b| b == "FEES");
        let fees_before_prin = active_buckets
            .iter()
            .position(|b| b == "FEES")
            .is_some_and(|fp| {
                active_buckets
                    .iter()
                    .position(|b| b == "PRINCIPAL")
                    .is_none_or(|pp| fp < pp)
            });
        let mut pay_closed_bill_fees =
            |rem: &mut i64,
             dep_f: &mut i64,
             bs: &mut [ServicingBill],
             tcd: &mut Vec<u32>,
             ba: &mut Vec<DepositBillAllocation>|
             -> Result<i64, String> {
                let mut beyond_bills = 0i64;
                if input.fees_count_toward_delinquency || *rem <= 0 {
                    return Ok(beyond_bills);
                }
                for (bi, b) in bs.iter_mut().enumerate() {
                    if *rem <= 0 {
                        break;
                    }
                    if b.remaining_due_cents == 0
                        && Ymd::parse(&b.period_start).is_some_and(|ps| ps <= *eff)
                    {
                        let fee_due = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                        let pf = (*rem).min(fee_due);
                        if pf > 0 {
                            *rem -= pf;
                            beyond_bills = checked_add_i64(
                                beyond_bills,
                                fee_beyond_bill(b, pf),
                                "feesBeyondBillsCents",
                            )?;
                            b.paid_fees_cents =
                                checked_add_i64(b.paid_fees_cents, pf, "paidFeesCents")?;
                            b.total_paid_cents =
                                checked_add_i64(b.total_paid_cents, pf, "billTotalPaidCents")?;
                            b.payments.push(BillPaymentSlice {
                                deposit_id: dep.id.clone(),
                                effective_date: eff.to_iso(),
                                allocated_fees_cents: pf,
                                allocated_interest_cents: 0,
                                allocated_principal_cents: 0,
                                total_cents: pf,
                            });
                            b.split_payment = b.payments.len() > 1;
                            *dep_f = checked_add_i64(*dep_f, pf, "depositFeesCents")?;
                            if !tcd.contains(&b.bill_no) {
                                tcd.push(b.bill_no);
                            }
                            if let Some(ex) = ba.iter_mut().find(|a| a.bill_no == b.bill_no) {
                                ex.allocated_fees_cents = checked_add_i64(
                                    ex.allocated_fees_cents,
                                    pf,
                                    "billAllocFeesCents",
                                )?;
                                ex.total_cents =
                                    checked_add_i64(ex.total_cents, pf, "billAllocTotalCents")?;
                            } else {
                                ba.push(DepositBillAllocation {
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
                Ok(beyond_bills)
            };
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
            // #366, #374: The regular amount already paid this bill before it opened: its fee is no part of what a later bill is short of.
            let beyond = pay_closed_bill_fees(&mut remaining, &mut dep_fees, &mut bills, &mut touched, &mut bill_allocs)?;
            dated_fees_paid_before_bills =
                checked_add_i64(dated_fees_paid_before_bills, beyond, "datedFeePaidCents")?;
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
            let mut dated_fees_paid_in_bucket = false;
            for (group, bucket) in groups
                .iter()
                .flat_map(|g| active_buckets.iter().map(move |b| (g, b)))
            {
                if remaining <= 0 {
                    break;
                }
                if bucket == "FEES" && !fees_first && fees_before_prin && !dated_fees_paid_in_bucket {
                    dated_fees_paid_in_bucket = true;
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
                    let beyond = pay_closed_bill_fees(&mut remaining, &mut dep_fees, &mut bills, &mut touched, &mut bill_allocs)?;
                    dated_fees_paid_before_bills =
                        checked_add_i64(dated_fees_paid_before_bills, beyond, "datedFeePaidCents")?;
                }
                for &bi in group {
                    if remaining <= 0 {
                        break;
                    }
                    let unopened_period =
                        Ymd::parse(&bills[bi].period_start).is_some_and(|ps| ps > *eff);
                    let skip_unopened_fee = bucket == "FEES"
                        && (unopened_period
                            || (bill_dates[bi].0 > *eff
                                && (fees_only(dep)
                                    || bills[..bi].iter().any(|p| p.remaining_due_cents > 0))));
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
            let pushed_v = sched.credit_dated_fee_gaps(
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
                let unopened_period =
                    Ymd::parse(&bills[bi].period_start).is_some_and(|ps| ps > *eff);
                let block_unopened_fee = unopened_period
                    || (bill_dates[bi].0 > *eff
                        && (fees_only(dep)
                            || bills[..bi].iter().any(|p| p.remaining_due_cents > 0)));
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
                            // #319 Point 7: when FEES sits between INTEREST and PRINCIPAL (e.g. IFP),
                            // pay owed dated fees in this bucket before advancing to PRINCIPAL.
                            if !fees_first && fees_before_prin {
                                for df in &mut dated_fees {
                                    if remaining <= 0 {
                                        break;
                                    }
                                    if df.effective_date <= *eff && df.waived_date.is_none_or(|w| *eff < w) {
                                        let fee_due = (df.amount_cents - df.paid_cents).max(0);
                                        let pf_d = remaining.min(fee_due);
                                        if pf_d > 0 {
                                            remaining -= pf_d;
                                            df.paid_cents = checked_add_i64(df.paid_cents, pf_d, "datedFeePaidCents")?;
                                            df.paid_by.push(dep.id.clone());
                                            dep_fees = checked_add_i64(dep_fees, pf_d, "depositFeesCents")?;
                                            dated_fees_paid_before_bills =
                                                checked_add_i64(dated_fees_paid_before_bills, pf_d, "datedFeePaidCents")?;
                                        }
                                    }
                                }
                            }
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
            let pushed_h = sched.credit_dated_fee_gaps(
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

        // The last bill also asks for what late fees and added interest pushed off earlier bills (#277). Once every bill is
        // paid, what is left of a payment made before that due date pays it too, as it does on the due date itself.
        if remaining > 0 && !dep_excess_to_prin && bills.iter().all(|b| b.remaining_due_cents <= 0) {
            let asks = bills.iter().rposition(|b| b.total_due_cents > 0);
            let int = if pays("INTEREST") { remaining.min(amort_fee_pushed_int.max(0)) } else { 0 };
            let prin = if pays("PRINCIPAL") {
                (remaining - int).min((running_loan_principal - dep_prin).max(0))
            } else {
                0
            };
            let int_plus_prin = checked_add_i64(int, prin, "askedWhenPaidTotal")?;
            if let Some(k) = asks.filter(|_| int_plus_prin > 0) {
                let b = &mut bills[k];
                add_to_last_bill(b, int, prin)?;
                b.remaining_due_cents = (b.remaining_due_cents - int_plus_prin).max(0);
                b.status = "PAID".into();
                b.paid_interest_cents = checked_add_i64(b.paid_interest_cents, int, "paidInterestCents")?;
                b.paid_principal_cents = checked_add_i64(b.paid_principal_cents, prin, "paidPrincipalCents")?;
                b.total_paid_cents = checked_add_i64(b.total_paid_cents, int_plus_prin, "billTotalPaidCents")?;
                match b.payments.last_mut().filter(|s| s.deposit_id == dep.id) {
                    Some(s) => {
                        s.allocated_interest_cents =
                            checked_add_i64(s.allocated_interest_cents, int, "sliceInt")?;
                        s.allocated_principal_cents =
                            checked_add_i64(s.allocated_principal_cents, prin, "slicePrin")?;
                        s.total_cents = checked_add_i64(s.total_cents, int_plus_prin, "sliceTot")?;
                    }
                    None => b.payments.push(BillPaymentSlice {
                        deposit_id: dep.id.clone(),
                        effective_date: eff.to_iso(),
                        allocated_fees_cents: 0,
                        allocated_interest_cents: int,
                        allocated_principal_cents: prin,
                        total_cents: int_plus_prin,
                    }),
                }
                match bill_allocs.iter_mut().find(|a| a.bill_no == b.bill_no) {
                    Some(a) => {
                        a.allocated_interest_cents =
                            checked_add_i64(a.allocated_interest_cents, int, "baInt")?;
                        a.allocated_principal_cents =
                            checked_add_i64(a.allocated_principal_cents, prin, "baPrin")?;
                        a.total_cents = checked_add_i64(a.total_cents, int_plus_prin, "baTot")?;
                    }
                    None => {
                        touched.push(b.bill_no);
                        bill_allocs.push(DepositBillAllocation {
                            bill_no: b.bill_no,
                            due_date: b.due_date.clone(),
                            allocated_fees_cents: 0,
                            allocated_interest_cents: int,
                            allocated_principal_cents: prin,
                            total_cents: int_plus_prin,
                            bill_remaining_after_cents: 0,
                        });
                    }
                }
                amort_fee_pushed_int -= int;
                remaining -= int_plus_prin;
                dep_int = checked_add_i64(dep_int, int, "depositInterestCents")?;
                dep_prin = checked_add_i64(dep_prin, prin, "depositPrincipalCents")?;
                sched.asked_when_paid.push((k, prin));
            }
        }

        // Optional excess-to-principal curtailment (#29)
        let mut dep_excess_prin = 0i64;
        if remaining > 0 && dep_excess_to_prin {
            let rem_prin_now = (running_loan_principal - dep_prin).max(0);
            dep_excess_prin = remaining.min(rem_prin_now);
            remaining -= dep_excess_prin;
            if dep_excess_prin > 0 {
                sched.amort_paid_ahead.push((*eff, -dep_excess_prin));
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
            let _ = pay_closed_bill_fees(&mut remaining, &mut dep_fees, &mut bills, &mut touched, &mut bill_allocs)?;
        }

        total_paid_prin_running =
            checked_add_i64(total_paid_prin_running, dep_prin, "totalPaidPrincipalCents")?;
        sched.principal_beyond_bills(*eff, dep_excess_prin);
        set_aside_cents -= (dep_prin - running_loan_principal).clamp(0, set_aside_cents);
        running_loan_principal = (running_loan_principal - dep_prin).max(0);
        if dep_prin > 0 {
            amort_prin_timeline.push((*eff, running_loan_principal));
            let reclass_dep = sched.refresh_io_bills(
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
            run_amort_lifecycle_day(d, sched, &mut am_mod_idx, &mut am_forgive_idx, &mut am_int_adj_idx, &mut am_cap_idx, &mut am_sa_idx, &mut re_age_idx, &mut modify_idx, &mut frequency_idx, &mut live_recalc_idx, &mut live_recalc_occurred, &mut running_loan_principal, &mut amort_paid_off, &mut amort_settled_on, &mut paid_off_date, &mut settled_on_any, &mut reopened_on_any, &mut total_paid_prin_running, &mut amort_forgiven_prin, &mut amort_forgiven_int, &mut amort_int_credit_to_prin, &mut amort_opening_int_remaining, &mut amort_opening_prin_reclass, &mut amort_unapplied_int_credit, &mut amort_fee_pushed_int, &mut amort_io_overpaid_credit, &mut amort_post_near_payoff, &mut amort_prin_timeline, &mut opening_deferred_int, &mut set_aside_cents, &mut total_capitalized_principal_cents, &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents, &mut total_forgiven_cents, &mut written_off_small_balance_cents, &mut amort_unmatched_refund_prin, &mut total_overpayment_cents, &mut unused_interest_credit_cents, &mut active_regular_pmt, &mut active_sm_pair, &mut post_last_bill_anchor, &mut bills, &mut bill_dates, &mut bill_reopen_due_floor, &mut deferred_carried_after, &mut next_bill_carried_after, &mut at_end_carried_after, &mut period_anchor_days, &mut is_io_bill, &mut dated_fees, &mut accrual_lines, &mut deposit_traces, &mut modifications_records, &mut warnings)?;
        } else if let Some(ri) = next_rf {
            processed_fwd_refund[ri] = true;

            let rf_ev = &forward_refunds[ri];
            let ref_d = counts_on(ri);
            ask_the_rest_on_last_bill(
                sched, ref_d, amort_paid_off, amort_post_near_payoff, amort_paid_off || amort_settled_on.is_some(), reopened_on_any,
                running_loan_principal, set_aside_cents,
                &mut amort_opening_int_remaining, &mut amort_fee_pushed_int, amort_io_overpaid_credit, amort_unapplied_int_credit,
                total_paid_prin_running, amort_forgiven_prin, amort_int_credit_to_prin, total_capitalized_principal_cents,
                total_set_aside_from_principal_cents, &mut bills, &bill_dates, &deferred_carried_after, &next_bill_carried_after,
                &at_end_carried_after, &dated_fees, &is_io_bill, &amort_prin_timeline,
            )?;
            let was_paid_off = amort_paid_off
                || (running_loan_principal == 0 && set_aside_cents == 0 && amort_post_near_payoff.is_some_and(|(_, p, i)| p == 0 && i <= 0))
                || (running_loan_principal == 0 && set_aside_cents == 0 && bills.is_empty() && amort_opening_int_remaining <= 0);
            // Refunds of one payoff that follow one another are one refund: the bills carry all of it (#279).
            let due_unpaid = bills.iter().zip(bill_dates.iter()).any(|(b, &(_, d))| d <= ref_d && b.remaining_due_cents > 0);
            let goes_on = refund_chain.filter(|chain| {
                !was_paid_off
                    && !due_unpaid
                    && chain.changes_seen == am_mod_idx
                    && !amort_lifecycle_dates.iter().any(|&d| chain.last_refund <= d && d < ref_d)
                    && bill_dates.last().is_some_and(|&(_, d)| d > ref_d)
            });
            let (prev_last_unpaid_p, prev_last_unpaid_i) = bills
                .last()
                .map_or((0, 0), |b| {
                    (
                        (b.scheduled_principal_cents - b.paid_principal_cents).max(0),
                        (b.scheduled_interest_cents - b.paid_interest_cents).max(0),
                    )
                });
            let nsc_rf = sched.non_slice_credits_for(&bills);
            sync_bill_payment_slices_to_totals(&mut bills, &mut deposit_traces, &nsc_rf);
            let rf_out = apply_cash_refund_event(
                input,
                rf_ev.eff,
                &rf_ev.refund,
                rf_ev.linked_dep_id.as_deref(),
                rf_ev.adhoc_dep,
                was_paid_off || goes_on.is_some(),
                running_loan_principal,
                &mut total_refunded_cents,
                &mut total_overpayment_cents,
                &mut deposit_traces,
                &mut bills,
                &bill_dates,
                &mut bill_reopen_due_floor,
                &mut dated_fees,
                &mut sched.bill_gap_credits,
            )?;
            sched.principal_beyond_bills(ref_d, -rf_out.rev_prin_on_top);
            let (mut rev_prin, mut rev_int) = (rf_out.rev_prin, rf_out.rev_int);
            reconcile_refund_against_interest_credit_traces(
                &mut deposit_traces,
                &mut bills,
                &mut rev_prin,
                &mut rev_int,
            )?;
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
            if rf_out.rev_gap_pushed_int != 0 {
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
                    unused_interest_credit_cents = 0;
                }
                refund_chain = if was_paid_off {
                    Some(RefundChain {
                        paid_off_on: po_prev.unwrap_or(ref_d),
                        last_refund: ref_d,
                        changes_seen: am_mod_idx,
                        interest: rev_int,
                    })
                } else if let Some(chain) = goes_on {
                    let since = accrue_across_rates_and_anchors(
                        running_loan_principal, chain.last_refund, ref_d, effective_base_rate_m, rate_overrides_m,
                        input.convention, input.rounding_mode, effective_anchor_opt,
                        &sched.anchor_schedule, ppy_u32, None, None,
                    )?.0;
                    let owed = checked_add_i64(
                        checked_add_i64(chain.interest, since, "amortRefundChainInt")?,
                        rev_int,
                        "amortRefundChainInt",
                    )?;
                    Some(RefundChain { last_refund: ref_d, interest: owed, ..chain })
                } else {
                    None
                };
                running_loan_principal = checked_add_i64(running_loan_principal, rev_prin, "amortRefundPrin")?;
                if rev_prin > total_paid_prin_running {
                    amort_unmatched_refund_prin = checked_add_i64(
                        amort_unmatched_refund_prin,
                        rev_prin - total_paid_prin_running,
                        "amortUnmatchedRefundPrin",
                    )?;
                }
                total_paid_prin_running = (total_paid_prin_running - rev_prin).max(0);
                let mut resplit_dp = 0i64;
                if !was_paid_off && goes_on.is_none() {
                    resplit_dp = resplit_amortized_future_bills_after_refund(
                        input,
                        ref_d,
                        &mut bills,
                        &bill_dates,
                        &mut deposit_traces,
                    )?;
                    if resplit_dp != 0 {
                        running_loan_principal = checked_sub_i64(
                            running_loan_principal,
                            resplit_dp,
                            "amortResplitPrin",
                        )?
                        .max(0);
                        total_paid_prin_running = checked_add_i64(
                            total_paid_prin_running,
                            resplit_dp,
                            "amortResplitPaidPrin",
                        )?
                        .max(0);
                    }
                }
                if rev_prin > 0 || resplit_dp != 0 {
                    amort_prin_timeline.push((ref_d, running_loan_principal));
                }
                if rev_prin > 0 {
                    if refund_chain.is_some() {
                        sched.principal_moves.push((ref_d, rev_prin));
                    } else {
                        let absorbed = move_refunded_principal(
                            ref_d,
                            rf_out.rev_prin_on_top,
                            &mut sched.amort_paid_ahead,
                            &mut sched.amort_refund_moves,
                        );
                        if absorbed > 0
                            && live_recalc_occurred
                            && !amort_paid_off
                            && amort_post_near_payoff.is_none()
                            && bill_dates.iter().any(|&(_, d)| d > ref_d)
                        {
                            sched.apply_one_recalc_batch(
                                LiveRecalcBatch {
                                    ev_date: ref_d,
                                    recalc_payment: false,
                                    first_due_override: None,
                                    scra_reduction: None,
                                    only_if_reopened: false,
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
                        let reclass_rf = sched.refresh_io_bills(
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
                            np_p, np_d, ref_d, effective_base_rate_m, rate_overrides_m,
                            input.convention, input.rounding_mode, effective_anchor_opt,
                            &sched.anchor_schedule, ppy_u32, None, None,
                        )?.0
                    } else {
                        0
                    };
                    amort_post_near_payoff = Some((
                        ref_d.max(np_d),
                        checked_add_i64(np_p, rev_prin, "amortRefundNpPrin")?,
                        checked_add_i64(checked_add_i64(np_i, acc, "amortRefundNpInt")?, rev_int, "amortRefundNpInt")?,
                    ));
                    // The refund opened the bills that payment had covered (#278).
                    if rev_prin > 0 && bill_dates.last().is_some_and(|&(_, last)| ref_d < last) {
                        sched.bills_reopened = true;
                    }
                } else if bills.is_empty() {
                    // #349: Paid-off AMORTIZED handoff reopened by standalone ad-hoc refund.
                    let reopened_int = checked_add_i64(
                        amort_opening_int_remaining,
                        rev_int,
                        "amortAdhocReopenInt",
                    )?;
                    amort_opening_int_remaining = 0;
                    amort_post_near_payoff = Some((ref_d, running_loan_principal, reopened_int));
                } else if unbilled_rev_int > 0 {
                    amort_opening_int_remaining = checked_add_i64(amort_opening_int_remaining, unbilled_rev_int, "amortRefundOpenInt")?;
                }
                if let Some(chain) = refund_chain {
                    let (open_prin, open_int) = match amort_post_near_payoff {
                        _ if was_paid_off => (rev_prin, rev_int),
                        Some((_, np_p, np_i)) => (np_p, np_i.max(0)),
                        None => (running_loan_principal, chain.interest.max(0)),
                    };
                    rebuild_reopened_bills_after_payoff(
                        chain.paid_off_on, ref_d, open_prin, open_int, false,
                        sched.paid_ahead_for_refund(rf_ev.linked_dep_id.as_deref()), active_regular_pmt,
                        input.billing_model, input.convention, input.rounding_mode,
                        use_anchor_for_conv, effective_first_anchor,
                        effective_base_rate_m, rate_overrides_m, &sched.anchor_schedule,
                        &period_anchor_days, &sched.period_freqs, &sched.period_sm_pairs, sched.active_freq,
                        active_sm_pair, false, &mut bills, &bill_dates,
                        &mut deposit_traces, &mut bill_reopen_due_floor, rate_timeline,
                    )?;
                    sched.bills_reopened = true;
                } else if reopened_on_any.is_some()
                    && !due_unpaid
                    && bill_dates.iter().any(|&(_, d)| d > ref_d)
                    && bills
                        .iter()
                        .zip(bill_dates.iter())
                        .filter(|(_, &(_, d))| d > ref_d)
                        .all(|(b, _)| b.total_paid_cents == 0)
                {
                    if let Some((_, np_p, np_i)) = amort_post_near_payoff {
                        rebuild_reopened_bills_after_payoff(
                            po_prev.unwrap_or(ref_d),
                            ref_d,
                            np_p,
                            np_i,
                            false,
                            sched.paid_ahead_for_refund(rf_ev.linked_dep_id.as_deref()),
                            active_regular_pmt,
                            input.billing_model,
                            input.convention,
                            input.rounding_mode,
                            use_anchor_for_conv,
                            effective_first_anchor,
                            effective_base_rate_m,
                            rate_overrides_m,
                            &sched.anchor_schedule,
                            &period_anchor_days,
                            &sched.period_freqs,
                            &sched.period_sm_pairs,
                            sched.active_freq,
                            active_sm_pair,
                            false,
                            &mut bills,
                            &bill_dates,
                            &mut deposit_traces,
                            &mut bill_reopen_due_floor,
                            rate_timeline,
                        )?;
                        sched.bills_reopened = true;
                    }
                } else if !bills.is_empty()
                    && bill_dates.last().is_some_and(|&(_, ld)| ref_d >= ld)
                {
                    apply_post_maturity_amort_refund_to_bills(
                        ref_d,
                        reopened_on_any,
                        running_loan_principal,
                        rev_prin,
                        rev_int,
                        rf_out.rev_prin_on_top,
                        unbilled_rev_int,
                        prev_last_unpaid_p,
                        prev_last_unpaid_i,
                        &mut bills,
                        &mut bill_reopen_due_floor,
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
        apply_bal_mod_to_amort_np(sched, md, amt, &mut amort_post_near_payoff, &mut accrual_lines)?;
        if amt > 0 && running_loan_principal > 0 {
            let was_po = amort_paid_off || amort_settled_on.is_some() && running_loan_principal == amt;
            let po_prev = amort_settled_on.or(paid_off_date);
            amort_paid_off = false;
            paid_off_date = None;
            if was_po {
                if let Some(sd) = po_prev {
                    settled_on_any = settled_on_any.or(Some(sd));
                    reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                    unused_interest_credit_cents = 0;
                    sched.advance_payments.remove(&md);
                    rebuild_reopened_bills_after_payoff(
                        sd, md, amt, 0, true, false, active_regular_pmt,
                        input.billing_model, input.convention, input.rounding_mode,
                        use_anchor_for_conv, effective_first_anchor,
                        effective_base_rate_m, rate_overrides_m, &sched.anchor_schedule,
                        &period_anchor_days, &sched.period_freqs, &sched.period_sm_pairs, sched.active_freq,
                        active_sm_pair, false, &mut bills, &bill_dates,
                        &mut deposit_traces, &mut bill_reopen_due_floor, rate_timeline,
                    )?;
                    sched.bills_reopened = true;
                }
            }
        }
    }
    if let Some(cd) = earliest_end_bm {
        let reclass_end = sched.refresh_io_bills(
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
    let default_fees_before_prin = input.allocation_strategy != AllocationStrategy::CustomOrder
        || default_waterfall.is_empty()
        || default_waterfall
            .iter()
            .position(|b| b == "FEES")
            .is_some_and(|fp| {
                default_waterfall
                    .iter()
                    .position(|b| b == "PRINCIPAL")
                    .is_none_or(|pp| fp < pp)
            });
    let amort_unpaid_dated_fees_snap: i64 = if default_fees_before_prin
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
    sched.take_advance_payment(snapshot, &mut active_regular_pmt);
    closing_regular_pmt = active_regular_pmt;
    if !amort_paid_off && amort_post_near_payoff.is_none() {
        let paid_before_lr3 = if input.billing_model == BillingModel::Amortized
            && live_recalc_idx < live_recalc_batches.len()
            && bills.iter().zip(bill_dates.iter()).any(|(b, &(_, bd))| bd > snapshot && b.total_paid_cents > 0)
            && (set_aside_events.iter().any(|e| e.eff <= snapshot)
                || add_to_principal_events.iter().any(|e| e.eff <= snapshot)
                || forgive_events.iter().any(|e| e.0 <= snapshot && e.2 > 0)
                || bal_mods_as_of_snapshot.iter().any(|&(md, a)| md <= snapshot && a < 0)
                || !sched.amort_paid_ahead.is_empty())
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
        // #371: Changes after the snapshot plan the bills to come again. The payoff of today counts on what was there before.
        if live_recalc_idx < live_recalc_batches.len() {
            sched.before_forecast = Some(BeforeForecast {
                balances: bills.iter().map(|b| (b.opening_balance_cents, b.balance_mod_cents)).collect(),
                principal_moves: sched.principal_moves.clone(),
                amort_refund_moves: sched.amort_refund_moves.clone(),
            });
        }
        sched.apply_live_recalc_up_to(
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
    ask_the_rest_on_last_bill(
        sched, snapshot, amort_paid_off, amort_post_near_payoff, amort_paid_off || amort_settled_on.is_some(), reopened_on_any,
        running_loan_principal, set_aside_cents,
        &mut amort_opening_int_remaining, &mut amort_fee_pushed_int, amort_io_overpaid_credit, amort_unapplied_int_credit,
        total_paid_prin_running, amort_forgiven_prin, amort_int_credit_to_prin, total_capitalized_principal_cents,
        total_set_aside_from_principal_cents, &mut bills, &bill_dates, &deferred_carried_after, &next_bill_carried_after,
        &at_end_carried_after, &dated_fees, &is_io_bill, &amort_prin_timeline,
    )?;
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
            let past_maturity = bill_dates.last().is_some_and(|&(_, ld)| ld <= snapshot);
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
    // Once the loan is paid off, bills show the principal of the contract, each its own share (#277).
    if !sched.last_due_changes.is_empty()
        && running_loan_principal == 0
        && set_aside_cents == 0
        && (amort_paid_off || amort_post_near_payoff.is_some_and(|(_, p, i)| p == 0 && i <= 0))
    {
        for (k, prin, moved) in std::mem::take(&mut sched.last_due_changes) {
            if let Some(b) = bills.get_mut(k) {
                b.scheduled_principal_cents = (b.scheduled_principal_cents - prin - moved).max(0);
                b.scheduled_interest_cents = checked_add_i64(b.scheduled_interest_cents, moved, "lastDueInterest")?;
            }
        }
    }
    if !sched.asked_when_paid.is_empty()
        && running_loan_principal == 0
        && set_aside_cents == 0
        && (amort_paid_off || amort_post_near_payoff.is_some_and(|(_, p, i)| p == 0 && i <= 0))
    {
        for (k, prin) in std::mem::take(&mut sched.asked_when_paid) {
            if let Some(b) = bills.get_mut(k) {
                b.scheduled_principal_cents = (b.scheduled_principal_cents - prin).max(0);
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
    run.active_regular_pmt = active_regular_pmt;
    run.active_sm_pair = active_sm_pair;
    run.post_last_bill_anchor = post_last_bill_anchor;
    run.set_aside_cents = set_aside_cents;
    run.total_capitalized_principal_cents = total_capitalized_principal_cents;
    run.total_set_aside_from_principal_cents = total_set_aside_from_principal_cents;
    run.total_set_aside_from_interest_cents = total_set_aside_from_interest_cents;
    run.total_refunded_cents = total_refunded_cents;
    run.total_overpayment_cents = total_overpayment_cents;
    run.total_forgiven_cents = total_forgiven_cents;
    run.written_off_small_balance_cents = written_off_small_balance_cents;
    run.held_early_payments_cents = held_early_payments_cents;
    run.unused_interest_credit_cents = unused_interest_credit_cents;
    run.settled_origination_fee_rebate_cents = settled_origination_fee_rebate_cents;
    run.paid_off_date = paid_off_date;
    run.settled_on_any = settled_on_any;
    run.reopened_on_any = reopened_on_any;
    run.live_recalc_occurred = live_recalc_occurred;
    run.modify_idx = modify_idx;
    run.frequency_idx = frequency_idx;
    run.re_age_idx = re_age_idx;
    run.live_recalc_idx = live_recalc_idx;
    run.closing_at_end_int = closing_at_end_int;
    run.closing_next_bill_int = closing_next_bill_int;
    run.closing_next_bill_paid_int = closing_next_bill_paid_int;
    run.closing_at_end_int_for_snap = closing_at_end_int_for_snap;
    run.closing_regular_pmt = closing_regular_pmt;
    run.dsi_principal = dsi_principal;
    run.dsi_unpaid_interest = dsi_unpaid_interest;
    run.dsi_cursor = dsi_cursor;
    run.dsi_bal_mod_idx = dsi_bal_mod_idx;
    run.amort_paid_off = amort_paid_off;
    run.amort_settled_on = amort_settled_on;
    run.amort_forgiven_prin = amort_forgiven_prin;
    run.amort_int_credit_to_prin = amort_int_credit_to_prin;
    run.amort_forgiven_int = amort_forgiven_int;
    run.amort_opening_int_remaining = amort_opening_int_remaining;
    run.mob_closing_last_assessed = mob_closing_last_assessed;
    run.mob_closing_billed_unpaid_interest = mob_closing_billed_unpaid_interest;
    run.mob_closing_open_billed_prin = mob_closing_open_billed_prin;
    run.mob_closing_stub_interest = mob_closing_stub_interest;
    run.mob_closing_split = mob_closing_split;
    run.mob_closing_split_wps = mob_closing_split_wps;
    run.dsi_closing_unpaid_interest = dsi_closing_unpaid_interest;
    run.dsi_neg_int_adj_credits = dsi_neg_int_adj_credits;
    run.dsi_closing_carry = dsi_closing_carry;
    run.dsi_closing_stretch_origin = dsi_closing_stretch_origin;
    run.amort_unapplied_int_credit_final = amort_unapplied_int_credit_final;
    run.amort_fee_pushed_int_final = amort_fee_pushed_int_final;
    run.amort_io_overpaid_credit_final = amort_io_overpaid_credit_final;
    run.amort_opening_prin_reclass = amort_opening_prin_reclass;
    run.amort_unmatched_refund_prin = amort_unmatched_refund_prin;
    run.amort_post_near_payoff_final = amort_post_near_payoff_final;
    run.bills = bills;
    run.bill_dates = bill_dates;
    run.deferred_carried_after = deferred_carried_after;
    run.next_bill_carried_after = next_bill_carried_after;
    run.at_end_carried_after = at_end_carried_after;
    run.is_io_bill = is_io_bill;
    run.bill_reopen_due_floor = bill_reopen_due_floor;
    run.period_anchor_days = period_anchor_days;
    run.dated_fees = dated_fees;
    run.deposit_traces = deposit_traces;
    run.accrual_lines = accrual_lines;
    run.warnings = warnings;
    run.modifications_records = modifications_records;
    run.processed_fwd_refund = processed_fwd_refund;
    run.amort_closing_deposits = amort_closing_deposits;
    run.dsi_pre_freq_skip_done = dsi_pre_freq_skip_done;
    run.dsi_wbp_closing_state = dsi_wbp_closing_state;
    run.amort_prin_timeline_final = amort_prin_timeline_final;
    Ok(())
}
