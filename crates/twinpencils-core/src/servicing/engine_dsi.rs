use super::helpers::*;
use super::late_fees::*;
use super::refunds_and_reopen::*;
use super::schedule_state::*;
use super::setup::*;
use super::types::*;
use crate::date::Ymd;
use crate::dsi::{
    accrue_across_rates_and_anchors, accrue_across_rates_and_anchors_with_carry,
    accrue_within_billing_period, AccrualStretchLine, DsiExactCarry, DsiInterestRoundingRule,
    WithinBillingPeriodAccrual,
};
use crate::{checked_add_i64, checked_sub_i64, MAX_MONETARY_CENTS};

#[allow(unused_variables, unused_mut, unused_assignments)]
pub(super) fn run_dsi_engine(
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
        opening_next_bill_int, opening_at_end_int, opening_deferred_int, opening_exact_carry, opening_stub_opt, opening_split_opt,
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
    let mut forgive_idx = 0usize;
    let mut int_adj_idx = 0usize;
    let mut cap_idx = 0usize;
    let mut sa_idx = 0usize;
    let mut dsi_at_end_deferred_int = opening_at_end_int;
    let mut dsi_at_end_released = false;
    if let Some(own) = opening_parsed.as_ref().and_then(|po| po.op.current_period_unpaid_interest_cents) {
        let open_month = |iv: &[(Ymd, Ymd)]| iv.iter().any(|&(a, b)| a <= schedule_start && schedule_start < b);
        if open_month(&sched.at_end_skip_intervals) {
            let own_clamped = own
                .min(dsi_unpaid_interest.saturating_add(opening_next_bill_int))
                .max(0);
            dsi_unpaid_interest -= own_clamped;
            dsi_at_end_deferred_int = checked_add_i64(dsi_at_end_deferred_int, own_clamped, "dsiOpeningAtEndInt")?;
        } else if open_month(&sched.waived_skip_intervals) {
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
    let refresh_dsi_io_bills = |sched: &mut ScheduleState<'_, '_>, prin_tl: &[(Ymd, i64)],
                                b_list: &mut [ServicingBill],
                                bd_list: &[(Ymd, Ymd)],
                                io_flags: &[bool],
                                pa_list: &[u8]|
     -> Result<(), String> {
        let _ = sched.refresh_io_bills(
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
    let accrue_dsi_segment = |sched: &ScheduleState<'_, '_>, prin: i64,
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
        let waived_skip_intervals = &sched.waived_skip_intervals;
        let at_end_skip_intervals = &sched.at_end_skip_intervals;
        if waived_skip_intervals.is_empty() && at_end_skip_intervals.is_empty() {
            if input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod {
                let (acc, _) = accrue_within_billing_period(
                    prin,
                    from,
                    to,
                    effective_base_rate_m,
                    rate_overrides_m,
                    input.convention,
                    input.rounding_mode,
                    effective_first_anchor,
                    &sched.anchor_schedule,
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
                    rate_overrides_m,
                    input.convention,
                    input.rounding_mode,
                    effective_anchor_opt,
                    &sched.anchor_schedule,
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
                    rate_overrides_m,
                    input.convention,
                    input.rounding_mode,
                    effective_first_anchor,
                    &sched.anchor_schedule,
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
                    rate_overrides_m,
                    input.convention,
                    input.rounding_mode,
                    effective_anchor_opt,
                    &sched.anchor_schedule,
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

    let mut bal_mod_reopens_dsi: Vec<(Ymd, i64)> = Vec::new();
    let advance_dsi_to = |bal_mod_reopens_dsi: &mut Vec<(Ymd, i64)>, sched: &mut ScheduleState<'_, '_>, target: Ymd,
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
                accrue_dsi_segment(sched, 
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
                bal_mod_reopens_dsi.push((md, amt));
            }
        }
        if target > *cursor {
            accrue_dsi_segment(sched, 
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
        if *at_end_int > 0 && sched.last_due.is_some_and(|last| target >= last) {
            *unpaid_int = checked_add_i64(*unpaid_int, *at_end_int, "dsiUnpaidInterestCents")?;
            *at_end_int = 0;
            *at_end_rel = true;
        }
        Ok(())
    };

    let apply_forgiveness_up_to = |bal_mod_reopens_dsi: &mut Vec<(Ymd, i64)>, sched: &mut ScheduleState<'_, '_>, cutoff: Ymd,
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
                                   written_off_sb: &mut i64,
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
            let (fd, ch_idx, fp, fi, ff, f_rem) = forgive_events[*f_idx];
            *f_idx += 1;
            // Issue #50: Accrue interest up to `fd` whenever principal changes (fp > 0 or charge-off f_rem);
            // for pure interest/fee forgiveness, subtract directly without splitting the accrual interval!
            if (f_rem || fp > 0) && fd >= *cursor {
                advance_dsi_to(bal_mod_reopens_dsi, sched, 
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
                let rem_fees = waive_all_open_fees(df_list, b_list, cur_bill_dates, fd)?;
                // #369: What is given up is what was owed: an interest credit that is still open has already lowered it.
                let forg_int = checked_add_i64(*unpaid_int, *at_end_int, "totalForgivenCents")?;
                let forg_now = checked_add_i64(
                    checked_add_i64(
                        checked_add_i64(*prin, *sa_cents, "totalForgivenCents")?,
                        forg_int,
                        "totalForgivenCents",
                    )?
                    .max(0),
                    rem_fees,
                    "totalForgivenCents",
                )?;
                if setup.small_balance_wo_change_idx == Some(ch_idx) {
                    *written_off_sb = checked_add_i64(*written_off_sb, forg_now, "writtenOffSmallBalanceCents")?;
                } else {
                    *total_forg = checked_add_i64(*total_forg, forg_now, "totalForgivenCents")?;
                }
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
                sched.io_take_off(fd, df_i, true, b_list, cur_bill_dates);
                let actual_ff = consume_dated_fees_up_to(df_list, fd, ff);
                *total_forg = checked_add_i64(*total_forg, df_p + df_i + actual_ff, "totalForgivenCents")?;
            }
        }
        Ok(())
    };

    // Chronological ADD_TO_PRINCIPAL & SET_ASIDE helper for DSI (#96)
    let apply_dsi_cap_and_set_aside_up_to = |bal_mod_reopens_dsi: &mut Vec<(Ymd, i64)>, sched: &mut ScheduleState<'_, '_>, cutoff: Ymd,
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
                        advance_dsi_to(bal_mod_reopens_dsi, sched, 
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
                            AddToPrincipalAmount::Cents(c) => {
                                if c > avail {
                                    sched.agreement_warnings.push(ServicingWarning {
                                        code: "ADD_TO_PRINCIPAL_CAPPED".into(),
                                        id: None,
                                        date: Some(cd.to_iso()),
                                        message: format!(
                                            "ADD_TO_PRINCIPAL requested {}¢ interest on {}, but only {}¢ is available to capitalize.",
                                            c, cd, avail
                                        ),
                                    });
                                }
                                c.min(avail)
                            }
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
                                &mut sched.io_taken_off,
                            );
                            sched.io_take_off(cd, cap_i - taken_cap, false, b_list, cur_bill_dates);
                        }
                    }
                    if let Some(f_amt) = ev.fees {
                        let max_f = match f_amt {
                            AddToPrincipalAmount::All => i64::MAX,
                            AddToPrincipalAmount::Cents(c) => c,
                        };
                        let take_f = consume_dated_fees_up_to(df_list, cd, max_f);
                        if let AddToPrincipalAmount::Cents(c) = f_amt {
                            if take_f < c {
                                sched.agreement_warnings.push(ServicingWarning {
                                    code: "ADD_TO_PRINCIPAL_CAPPED".into(),
                                    id: None,
                                    date: Some(cd.to_iso()),
                                    message: format!(
                                        "ADD_TO_PRINCIPAL requested {}¢ fees on {}, but only {}¢ is available to capitalize.",
                                        c, cd, take_f
                                    ),
                                });
                            }
                        }
                        added_p = checked_add_i64(added_p, take_f, "dsiCapFees")?;
                    }
                    if added_p > 0 {
                        *prin = checked_add_i64(*prin, added_p, "dsiPrincipalCents")?;
                        *tot_cap_prin = checked_add_i64(*tot_cap_prin, added_p, "totalCapitalizedPrincipal")?;
                        *stretch_carry = None;
                        prin_tl.push((cd, *prin));
                        sched.principal_moves.push((cd, added_p));
                    }
                }
                (_, Some(sd)) => {
                    let ev = set_aside_events[*s_idx].clone();
                    *s_idx += 1;
                    if sd >= *cursor {
                        advance_dsi_to(bal_mod_reopens_dsi, sched, 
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
                        sched.principal_moves.push((sd, -sa_p));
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
                            Some((onboarding_unpaid_count, sched.io_end)),
                            &mut sched.io_taken_off,
                        );
                        sched.io_take_off(sd, sa_i - taken_sa, false, b_list, cur_bill_dates);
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
        parsed_int_adjs,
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
    let try_close_dsi_by_credit_on = |bal_mod_reopens_dsi: &mut Vec<(Ymd, i64)>, sched: &mut ScheduleState<'_, '_>, cd: Ymd,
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
            advance_dsi_to(bal_mod_reopens_dsi, sched, 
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
            advance_dsi_to(bal_mod_reopens_dsi, sched, 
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
    let apply_dsi_principal_spilling_int_adjs_on = |bal_mod_reopens_dsi: &mut Vec<(Ymd, i64)>, sched: &mut ScheduleState<'_, '_>, d: Ymd,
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
            advance_dsi_to(bal_mod_reopens_dsi, sched, 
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
            advance_dsi_to(bal_mod_reopens_dsi, sched, 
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
            sched.principal_moves.push((d, -spill));
        }
        Ok(())
    };

    // Single-source-of-truth DSI lifecycle day step (shared by pre- and post-deposit loops).
    let mut run_dsi_lifecycle_day = |d: Ymd, mut sched: &mut ScheduleState<'_, '_>, mut bal_mod_reopens_dsi: &mut Vec<(Ymd, i64)>, __ref_forgive_idx: &mut usize, __ref_int_adj_idx: &mut usize, __ref_cap_idx: &mut usize, __ref_sa_idx: &mut usize, __ref_re_age_idx: &mut usize, __ref_modify_idx: &mut usize, __ref_frequency_idx: &mut usize, __ref_live_recalc_idx: &mut usize, __ref_live_recalc_occurred: &mut bool, __ref_dsi_principal: &mut i64, __ref_dsi_unpaid_interest: &mut i64, __ref_dsi_at_end_deferred_int: &mut i64, __ref_dsi_at_end_released: &mut bool, __ref_dsi_cursor: &mut Ymd, __ref_dsi_bal_mod_idx: &mut usize, mut dsi_wbp_state: &mut WithinBillingPeriodAccrual, __ref_dsi_stretch_carry: &mut Option<DsiExactCarry>, __ref_set_aside_cents: &mut i64, __ref_total_capitalized_principal_cents: &mut i64, __ref_total_set_aside_from_principal_cents: &mut i64, __ref_total_set_aside_from_interest_cents: &mut i64, __ref_total_forgiven_cents: &mut i64, __ref_written_off_small_balance_cents: &mut i64, __ref_total_overpayment_cents: &mut i64, __ref_unused_interest_credit_cents: &mut i64, __ref_paid_off_date: &mut Option<Ymd>, __ref_active_regular_pmt: &mut i64, __ref_active_sm_pair: &mut [u8; 2], __ref_post_last_bill_anchor: &mut u8, mut bills: &mut Vec<ServicingBill>, mut bill_dates: &mut Vec<(Ymd, Ymd)>, mut deferred_carried_after: &mut Vec<i64>, mut next_bill_carried_after: &mut Vec<i64>, mut at_end_carried_after: &mut Vec<i64>, mut period_anchor_days: &mut Vec<u8>, mut is_io_bill: &mut Vec<bool>, mut dsi_prin_timeline: &mut Vec<(Ymd, i64)>, mut dated_fees: &mut Vec<DatedFeeState>, mut accrual_lines: &mut Vec<AccrualStretchLine>, mut deposit_traces: &mut Vec<DepositAllocationTrace>, mut modifications_records: &mut Vec<ServicingModificationRecord>, mut warnings: &mut Vec<ServicingWarning>| -> Result<(), String> {
        let mut forgive_idx = *__ref_forgive_idx;
        let mut int_adj_idx = *__ref_int_adj_idx;
        let mut cap_idx = *__ref_cap_idx;
        let mut sa_idx = *__ref_sa_idx;
        let mut re_age_idx = *__ref_re_age_idx;
        let mut modify_idx = *__ref_modify_idx;
        let mut frequency_idx = *__ref_frequency_idx;
        let mut live_recalc_idx = *__ref_live_recalc_idx;
        let mut live_recalc_occurred = *__ref_live_recalc_occurred;
        let mut dsi_principal = *__ref_dsi_principal;
        let mut dsi_unpaid_interest = *__ref_dsi_unpaid_interest;
        let mut dsi_at_end_deferred_int = *__ref_dsi_at_end_deferred_int;
        let mut dsi_at_end_released = *__ref_dsi_at_end_released;
        let mut dsi_cursor = *__ref_dsi_cursor;
        let mut dsi_bal_mod_idx = *__ref_dsi_bal_mod_idx;
        let mut dsi_stretch_carry = *__ref_dsi_stretch_carry;
        let mut set_aside_cents = *__ref_set_aside_cents;
        let mut total_capitalized_principal_cents = *__ref_total_capitalized_principal_cents;
        let mut total_set_aside_from_principal_cents = *__ref_total_set_aside_from_principal_cents;
        let mut total_set_aside_from_interest_cents = *__ref_total_set_aside_from_interest_cents;
        let mut total_forgiven_cents = *__ref_total_forgiven_cents;
        let mut written_off_small_balance_cents = *__ref_written_off_small_balance_cents;
        let mut total_overpayment_cents = *__ref_total_overpayment_cents;
        let mut unused_interest_credit_cents = *__ref_unused_interest_credit_cents;
        let mut paid_off_date = *__ref_paid_off_date;
        let mut active_regular_pmt = *__ref_active_regular_pmt;
        let mut active_sm_pair = *__ref_active_sm_pair;
        let mut post_last_bill_anchor = *__ref_post_last_bill_anchor;
        #[allow(clippy::redundant_closure_call)]
        let __lifecycle_res: Result<(), String> = (|| {
            apply_forgiveness_up_to(bal_mod_reopens_dsi, sched, 
                d, false, &mut forgive_idx, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                &mut dsi_at_end_deferred_int, &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                dsi_wbp_state, &mut dsi_stretch_carry, bill_dates, &mut total_forgiven_cents, &mut written_off_small_balance_cents,
                &mut paid_off_date, dated_fees, bills, dsi_prin_timeline, &mut set_aside_cents,
                accrual_lines,
            )?;
            apply_dsi_cap_and_set_aside_up_to(bal_mod_reopens_dsi, sched, 
                d, false, &mut cap_idx, &mut sa_idx, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                &mut dsi_at_end_deferred_int, &mut dsi_at_end_released, &mut set_aside_cents,
                &mut total_capitalized_principal_cents, &mut total_set_aside_from_principal_cents,
                &mut total_set_aside_from_interest_cents, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                dsi_wbp_state, &mut dsi_stretch_carry, bill_dates, bills, dsi_prin_timeline,
                dated_fees, accrual_lines,
            )?;
            sched.apply_re_age_up_to(
                d, &mut re_age_idx, bills, bill_dates, deferred_carried_after,
                next_bill_carried_after, at_end_carried_after,
                period_anchor_days, is_io_bill, warnings, post_last_bill_anchor, active_sm_pair,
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
                    advance_dsi_to(bal_mod_reopens_dsi, sched, 
                        d, &mut p_tmp, &mut ui_tmp, &mut ae_tmp, &mut aer_tmp, &mut cur_tmp,
                        &mut bm_tmp, &mut wbp_tmp, &mut carry_tmp, bill_dates, &mut ptl_tmp,
                        &mut lines_tmp,
                    )?;
                }
                let mut ia_tmp = int_adj_idx;
                apply_int_adjs_up_to(d, &mut ia_tmp, &mut p_tmp, &mut ui_tmp)?;
                // A payment lowered by the interest saved or a non-recalc rebuild (e.g. TERM KEEP) starts from the
                // real balance when a bill is overdue: the interest until this day is part of what is due (#313 Q D, #315, #319 P4).
                let batch = &live_recalc_batches[live_recalc_idx];
                let late_non_recalc = !batch.recalc_payment
                    && bills
                        .iter()
                        .zip(bill_dates.iter())
                        .any(|(b, &(_, due))| due < d && b.remaining_due_cents > 0);
                let use_pre = bm_tmp == dsi_bal_mod_idx && ia_tmp == int_adj_idx && !late_non_recalc;
                let lr_carry = if input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod {
                    if use_pre { dsi_wbp_state.to_carry() } else { wbp_tmp.to_carry() }
                } else if use_pre {
                    dsi_stretch_carry
                } else {
                    carry_tmp
                };
                if use_pre {
                    LiveRecalcContext {
                        real_principal: dsi_principal,
                        interest_to: Some((dsi_cursor, dsi_unpaid_interest, dsi_at_end_deferred_int)),
                        bal_mods_applied: dsi_bal_mod_idx,
                        cur_set_aside: set_aside_cents,
                        future_unpaid_dated_fees: 0,
                        future_opening_int: 0,
                        future_int_credit: 0,
                        dsi_carry: lr_carry,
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
                        dsi_carry: lr_carry,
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
                    dsi_carry: if input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod {
                        dsi_wbp_state.to_carry()
                    } else {
                        dsi_stretch_carry
                    },
                }
            };
            sched.apply_live_recalc_up_to(
                d, false, &mut live_recalc_idx, &mut live_recalc_occurred, &mut active_regular_pmt,
                lr_ctx, bills, bill_dates, deferred_carried_after,
                next_bill_carried_after, at_end_carried_after,
                period_anchor_days, is_io_bill,
            )?;
            while modify_idx < modify_events.len()
                && modify_events[modify_idx].eff <= d
                && dsi_principal == 0
                && set_aside_cents == 0
                && dsi_unpaid_interest <= 0
                && dsi_at_end_deferred_int <= 0
            {
                sched.modify_settled[modify_idx] = true;
                modify_idx += 1;
            }
            if modify_idx < modify_events.len() && modify_events[modify_idx].eff <= d {
                if d >= dsi_cursor {
                    advance_dsi_to(bal_mod_reopens_dsi, sched, 
                        d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                        &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                        dsi_wbp_state, &mut dsi_stretch_carry, bill_dates, dsi_prin_timeline,
                        accrual_lines,
                    )?;
                }
                apply_int_adjs_up_to(d, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest)?;
                if let Some(agreed) = modify_events.get(modify_idx).map(|e| e.eff).filter(|&e| e <= d) {
                    let (_, moved_p, _) = release_payments_on_replaced_bills(
                        agreed,
                        dsi_principal,
                        None,
                        None,
                        bills,
                        bill_dates,
                        deposit_traces,
                        &mut sched.bill_gap_credits,
                        &mut total_overpayment_cents,
                    )?;
                    dsi_principal = (dsi_principal - moved_p).max(0);
                }
                if sched.apply_modify_up_to(
                    d, false, &mut modify_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                    Some(&mut dsi_at_end_deferred_int), None,
                    &mut set_aside_cents, &mut total_forgiven_cents, &mut total_capitalized_principal_cents,
                    &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents,
                    &mut active_regular_pmt, bills, bill_dates, deferred_carried_after,
                    next_bill_carried_after, at_end_carried_after,
                    period_anchor_days, is_io_bill, modifications_records,
                    &mut post_last_bill_anchor, &mut active_sm_pair,
                )? {
                    sched.sm_pair = active_sm_pair;
                    dsi_stretch_carry = None;
                    dsi_prin_timeline.push((d, dsi_principal));
                }
            }
            while frequency_idx < frequency_events.len()
                && frequency_events[frequency_idx].eff <= d
                && dsi_principal == 0
                && set_aside_cents == 0
                && dsi_unpaid_interest <= 0
                && dsi_at_end_deferred_int <= 0
            {
                frequency_idx += 1;
            }
            if frequency_idx < frequency_events.len() && frequency_events[frequency_idx].eff <= d {
                if d >= dsi_cursor {
                    advance_dsi_to(bal_mod_reopens_dsi, sched, 
                        d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                        &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                        dsi_wbp_state, &mut dsi_stretch_carry, bill_dates, dsi_prin_timeline,
                        accrual_lines,
                    )?;
                }
                apply_int_adjs_up_to(d, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest)?;
                if let Some(agreed) = frequency_events.get(frequency_idx).map(|e| e.eff).filter(|&e| e <= d) {
                    let (_, moved_p, _) = release_payments_on_replaced_bills(
                        agreed,
                        dsi_principal,
                        None,
                        None,
                        bills,
                        bill_dates,
                        deposit_traces,
                        &mut sched.bill_gap_credits,
                        &mut total_overpayment_cents,
                    )?;
                    if moved_p > 0 {
                        dsi_principal = (dsi_principal - moved_p).max(0);
                        dsi_prin_timeline.push((agreed, dsi_principal));
                    }
                }
                if sched.apply_frequency_up_to(
                    d, false, &mut frequency_idx, dsi_principal, &mut dsi_unpaid_interest, Some(&mut dsi_at_end_deferred_int), set_aside_cents,
                    Some(dsi_cursor),
                    &mut active_regular_pmt, bills, bill_dates, deferred_carried_after,
                    next_bill_carried_after, at_end_carried_after,
                    period_anchor_days, is_io_bill,
                    &mut post_last_bill_anchor, &mut active_sm_pair,
                )? {
                    sched.sm_pair = active_sm_pair;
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
                                    rate_overrides_m,
                                    input.convention,
                                    input.rounding_mode,
                                    effective_anchor_opt,
                                    &sched.anchor_schedule,
                                    ppy_u32,
                                    None,
                                    None,
                                )
                                .ok()
                                .map(|(v, _)| v.min(l.interest_cents))
                            })
                            .fold(0i64, i64::saturating_add)
                    };
                    for iv in sched.waived_skip_intervals.iter().copied() {
                        if iv.0 < d && iv.1 > d && dsi_pre_freq_skip_done.insert(iv) {
                            let neg_cr: i64 = parsed_int_adjs[..int_adj_idx]
                                .iter()
                                .filter(|&&(_, _, a)| a.amount_cents < 0)
                                .map(|&(_, _, a)| -a.amount_cents)
                                .fold(0i64, i64::saturating_add);
                            let own = pre_skip_own(iv.0, d, accrual_lines)
                                .min(dsi_unpaid_interest.saturating_add(neg_cr).max(0));
                            dsi_unpaid_interest = checked_sub_i64(dsi_unpaid_interest, own, "dsiFreqWaivedPreInt")?;
                        }
                    }
                    for iv in sched.at_end_skip_intervals.iter().copied() {
                        if iv.0 < d && iv.1 > d && dsi_pre_freq_skip_done.insert(iv) {
                            let own = pre_skip_own(iv.0, d, accrual_lines).min(dsi_unpaid_interest.max(0));
                            dsi_unpaid_interest -= own;
                            dsi_at_end_deferred_int = checked_add_i64(dsi_at_end_deferred_int, own, "dsiFreqAtEndPreInt")?;
                        }
                    }
                }
            }
            let closed_by_cr = try_close_dsi_by_credit_on(bal_mod_reopens_dsi, sched, 
                d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx, &mut int_adj_idx,
                dsi_wbp_state, &mut dsi_stretch_carry, &mut set_aside_cents,
                &mut unused_interest_credit_cents, &mut paid_off_date, dsi_prin_timeline,
                bills, bill_dates, dated_fees, accrual_lines, warnings,
            )?;
            if !closed_by_cr {
                apply_dsi_principal_spilling_int_adjs_on(bal_mod_reopens_dsi, sched, 
                    d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                    &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx, &mut int_adj_idx,
                    dsi_wbp_state, &mut dsi_stretch_carry, &paid_off_date, dsi_prin_timeline,
                    bill_dates, accrual_lines,
                )?;
            }
            Ok(())
        })();
        *__ref_forgive_idx = forgive_idx;
        *__ref_int_adj_idx = int_adj_idx;
        *__ref_cap_idx = cap_idx;
        *__ref_sa_idx = sa_idx;
        *__ref_re_age_idx = re_age_idx;
        *__ref_modify_idx = modify_idx;
        *__ref_frequency_idx = frequency_idx;
        *__ref_live_recalc_idx = live_recalc_idx;
        *__ref_live_recalc_occurred = live_recalc_occurred;
        *__ref_dsi_principal = dsi_principal;
        *__ref_dsi_unpaid_interest = dsi_unpaid_interest;
        *__ref_dsi_at_end_deferred_int = dsi_at_end_deferred_int;
        *__ref_dsi_at_end_released = dsi_at_end_released;
        *__ref_dsi_cursor = dsi_cursor;
        *__ref_dsi_bal_mod_idx = dsi_bal_mod_idx;
        *__ref_dsi_stretch_carry = dsi_stretch_carry;
        *__ref_set_aside_cents = set_aside_cents;
        *__ref_total_capitalized_principal_cents = total_capitalized_principal_cents;
        *__ref_total_set_aside_from_principal_cents = total_set_aside_from_principal_cents;
        *__ref_total_set_aside_from_interest_cents = total_set_aside_from_interest_cents;
        *__ref_total_forgiven_cents = total_forgiven_cents;
        *__ref_written_off_small_balance_cents = written_off_small_balance_cents;
        *__ref_total_overpayment_cents = total_overpayment_cents;
        *__ref_unused_interest_credit_cents = unused_interest_credit_cents;
        *__ref_paid_off_date = paid_off_date;
        *__ref_active_regular_pmt = active_regular_pmt;
        *__ref_active_sm_pair = active_sm_pair;
        *__ref_post_last_bill_anchor = post_last_bill_anchor;
        __lifecycle_res
    };

    // An advance after a payoff reopens the bills on its own day so later changes and payments find them open (#289).
    macro_rules! reopen_by_advance_up_to {
        ($to:expr) => {
            while paid_off_date.is_some()
                && bal_mods_as_of_snapshot
                    .get(dsi_bal_mod_idx)
                    .is_some_and(|&(md, _)| md <= $to && md >= dsi_cursor)
            {
                advance_dsi_to(
                    &mut bal_mod_reopens_dsi,
                    sched,
                    bal_mods_as_of_snapshot[dsi_bal_mod_idx].0,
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
                for (md, amt) in bal_mod_reopens_dsi.drain(..) {
                    if let Some(po_d) = paid_off_date {
                        settled_on_any = settled_on_any.or(Some(po_d));
                        reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                        sched.reopened_by_advance = true;
                        sched.advance_payments.remove(&md);
                        paid_off_date = None;
                        unused_interest_credit_cents = 0;
                        rebuild_reopened_bills_after_payoff(
                            po_d, md, amt, 0, true, false, active_regular_pmt,
                            input.billing_model, input.convention, input.rounding_mode,
                            use_anchor_for_conv, effective_first_anchor,
                            effective_base_rate_m, rate_overrides_m, &sched.anchor_schedule,
                            &period_anchor_days, &sched.period_freqs, &sched.period_sm_pairs, sched.active_freq,
                            active_sm_pair, false, &mut bills, &bill_dates,
                            &mut deposit_traces, &mut bill_reopen_due_floor, rate_timeline,
                        )?;
                    }
                }
            }
        };
    }

    let mut dep_queue = init_dep_queue(indexed_deposits);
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
            sched.mark_later_skip_months(ref_d, &bills, &bill_dates);
            while dsi_rf_lc_idx < dsi_lifecycle_dates.len() && dsi_lifecycle_dates[dsi_rf_lc_idx] < ref_d {
                let d = dsi_lifecycle_dates[dsi_rf_lc_idx];
                dsi_rf_lc_idx += 1;
                if d >= dsi_cursor {
                    advance_dsi_to(&mut bal_mod_reopens_dsi, sched, 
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
                    apply_forgiveness_up_to(&mut bal_mod_reopens_dsi, sched, 
                        fd, true, &mut forgive_idx, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                        &mut dsi_at_end_deferred_int, &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                        &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut total_forgiven_cents, &mut written_off_small_balance_cents,
                        &mut paid_off_date, &mut dated_fees, &mut bills, &mut dsi_prin_timeline, &mut set_aside_cents,
                        &mut accrual_lines,
                    )?;
                }
                while forgive_idx < forgive_events.len()
                    && forgive_events[forgive_idx].0 <= d
                    && setup.small_balance_wo_change_idx == Some(forgive_events[forgive_idx].1)
                {
                    let fd = forgive_events[forgive_idx].0;
                    apply_forgiveness_up_to(&mut bal_mod_reopens_dsi, sched, 
                        fd, false, &mut forgive_idx, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                        &mut dsi_at_end_deferred_int, &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                        &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut total_forgiven_cents, &mut written_off_small_balance_cents,
                        &mut paid_off_date, &mut dated_fees, &mut bills, &mut dsi_prin_timeline, &mut set_aside_cents,
                        &mut accrual_lines,
                    )?;
                }
                apply_dsi_cap_and_set_aside_up_to(&mut bal_mod_reopens_dsi, sched, 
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
                        advance_dsi_to(&mut bal_mod_reopens_dsi, sched, 
                            d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                            &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                            &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut dsi_prin_timeline,
                            &mut accrual_lines,
                        )?;
                    }
                    apply_int_adjs_up_to(d, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest)?;
                    sched.settle_modify_phase_a(
                        mi, &mut dsi_principal, &mut dsi_unpaid_interest,
                        Some(&mut dsi_at_end_deferred_int), &mut set_aside_cents,
                        &mut total_forgiven_cents, &mut total_capitalized_principal_cents,
                        &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents,
                    )?;
                    dsi_stretch_carry = None;
                }
                sched.sync_frequency_anchors_up_to(
                    d,
                    frequency_events,
                    frequency_idx,
                    post_last_bill_anchor,
                    active_sm_pair,
                    &bill_dates,
                    opening_parsed.as_ref().and_then(|po| po.current_period_start),
                    schedule_start,
                );
                if dsi_principal != before_p {
                    dsi_stretch_carry = None;
                    dsi_prin_timeline.push((d, dsi_principal));
                    sched.principal_moves.push((d, dsi_principal - before_p));
                }
            }
            if ref_d >= dsi_cursor {
                advance_dsi_to(&mut bal_mod_reopens_dsi, sched, 
                    ref_d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                    &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                    &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut dsi_prin_timeline,
                    &mut accrual_lines,
                )?;
            }
            for (md, amt) in bal_mod_reopens_dsi.drain(..) {
                if let Some(po_d) = paid_off_date {
                    settled_on_any = settled_on_any.or(Some(po_d));
                    reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                    sched.reopened_by_advance = true;
                    sched.advance_payments.remove(&md);
                    paid_off_date = None;
                    unused_interest_credit_cents = 0;
                    rebuild_reopened_bills_after_payoff(
                        po_d, md, amt, 0, true, false, active_regular_pmt,
                        input.billing_model, input.convention, input.rounding_mode,
                        use_anchor_for_conv, effective_first_anchor,
                        effective_base_rate_m, rate_overrides_m, &sched.anchor_schedule,
                        &period_anchor_days, &sched.period_freqs, &sched.period_sm_pairs, sched.active_freq,
                        active_sm_pair, false, &mut bills, &bill_dates,
                        &mut deposit_traces, &mut bill_reopen_due_floor, rate_timeline,
                    )?;
                }
            }
            let was_paid_off = dsi_principal == 0 && set_aside_cents == 0 && dsi_unpaid_interest <= 0;
            // Refunds of one payoff that follow one another are one refund: the bills carry all of it (#279).
            let due_unpaid = bills.iter().zip(bill_dates.iter()).any(|(b, &(_, d))| d <= ref_d && b.remaining_due_cents > 0);
            let goes_on = refund_chain.filter(|chain| {
                !was_paid_off
                    && !due_unpaid
                    && chain.changes_seen == dsi_bal_mod_idx
                    && !dsi_lifecycle_dates.iter().any(|&d| chain.last_refund <= d && d < ref_d)
                    && bill_dates.last().is_some_and(|&(_, d)| d > ref_d)
            });
            let nsc_rf = sched.non_slice_credits_for(&bills);
            sync_bill_payment_slices_to_totals(&mut bills, &mut deposit_traces, &nsc_rf);
            split_bill_lines_like_payments(&mut bills, &mut deposit_traces, Some(input), &[]);
            let due_before = paid_on_due_bills(&bills, &bill_dates, ref_d);
            let rf_out = apply_cash_refund_event(
                input,
                ref_d,
                &rf_ev.refund,
                rf_ev.linked_dep_id.as_deref(),
                rf_ev.adhoc_dep,
                was_paid_off || goes_on.is_some(),
                dsi_principal,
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
            let due_after = paid_on_due_bills(&bills, &bill_dates, ref_d);
            let on_due = (
                due_before.0.saturating_sub(due_after.0).max(0),
                due_before.1.saturating_sub(due_after.1).max(0),
            );
            sched.paid_beyond_due_bills(ref_d, rf_out.rev_int, rf_out.rev_prin, on_due, -1);
            let (mut rev_prin, mut rev_int) = (rf_out.rev_prin, rf_out.rev_int);
            reconcile_refund_against_interest_credit_traces(
                &mut deposit_traces,
                &mut bills,
                &mut rev_prin,
                &mut rev_int,
            )?;
            if rev_prin > 0 || rev_int > 0 {
                let po_prev = paid_off_date;
                if was_paid_off && settled_on_any.is_none() {
                    settled_on_any = po_prev.or(Some(ref_d));
                }
                if was_paid_off {
                    reopened_on_any = Some(reopened_on_any.map_or(ref_d, |e| e.max(ref_d)));
                    paid_off_date = None;
                    unused_interest_credit_cents = 0;
                }
                dsi_principal = checked_add_i64(dsi_principal, rev_prin, "dsiRefundPrin")?;
                dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, rev_int, "dsiRefundInt")?;
                if rev_prin > 0 {
                    dsi_stretch_carry = None;
                    dsi_prin_timeline.push((ref_d, dsi_principal));
                    sched.principal_moves.push((ref_d, rev_prin));
                }
                refund_chain = if was_paid_off {
                    Some(RefundChain {
                        paid_off_on: po_prev.unwrap_or(ref_d),
                        last_refund: ref_d,
                        changes_seen: dsi_bal_mod_idx,
                        interest: 0,
                    })
                } else {
                    goes_on.map(|chain| RefundChain { last_refund: ref_d, ..chain })
                };
                if let Some(chain) = refund_chain {
                    let (open_prin, open_int) = if was_paid_off {
                        (rev_prin, rev_int)
                    } else {
                        (dsi_principal, dsi_unpaid_interest.max(0))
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
                } else if rev_prin > 0 {
                    refresh_dsi_io_bills(sched, &dsi_prin_timeline, &mut bills, &bill_dates, &is_io_bill, &period_anchor_days)?;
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
            reopen_by_advance_up_to!(d);
            run_dsi_lifecycle_day(d, sched, &mut bal_mod_reopens_dsi, &mut forgive_idx, &mut int_adj_idx, &mut cap_idx, &mut sa_idx, &mut re_age_idx, &mut modify_idx, &mut frequency_idx, &mut live_recalc_idx, &mut live_recalc_occurred, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int, &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx, &mut dsi_wbp_state, &mut dsi_stretch_carry, &mut set_aside_cents, &mut total_capitalized_principal_cents, &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents, &mut total_forgiven_cents, &mut written_off_small_balance_cents, &mut total_overpayment_cents, &mut unused_interest_credit_cents, &mut paid_off_date, &mut active_regular_pmt, &mut active_sm_pair, &mut post_last_bill_anchor, &mut bills, &mut bill_dates, &mut deferred_carried_after, &mut next_bill_carried_after, &mut at_end_carried_after, &mut period_anchor_days, &mut is_io_bill, &mut dsi_prin_timeline, &mut dated_fees, &mut accrual_lines, &mut deposit_traces, &mut modifications_records, &mut warnings)?;
        }
        reopen_by_advance_up_to!(eff.add_days(-1));
        // Same-day partial FORGIVE (forgiveRemaining: false), ADD_TO_PRINCIPAL and SET_ASIDE come before today's payment (#134).
        apply_forgiveness_up_to(&mut bal_mod_reopens_dsi, sched, 
            *eff, true, &mut forgive_idx, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
            &mut dsi_at_end_deferred_int, &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
            &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut total_forgiven_cents, &mut written_off_small_balance_cents,
            &mut paid_off_date, &mut dated_fees, &mut bills, &mut dsi_prin_timeline, &mut set_aside_cents,
            &mut accrual_lines,
        )?;
        // Same-day ADD_TO_PRINCIPAL and SET_ASIDE come before today's payment too (#134).
        apply_dsi_cap_and_set_aside_up_to(&mut bal_mod_reopens_dsi, sched, 
            *eff, false, &mut cap_idx, &mut sa_idx, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
            &mut dsi_at_end_deferred_int, &mut dsi_at_end_released, &mut set_aside_cents,
            &mut total_capitalized_principal_cents, &mut total_set_aside_from_principal_cents,
            &mut total_set_aside_from_interest_cents, &mut dsi_cursor, &mut dsi_bal_mod_idx,
            &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut bills, &mut dsi_prin_timeline,
            &mut dated_fees, &mut accrual_lines,
        )?;
        // Same-day RE_AGE clears prior missed bills before applying today's payment (#51)
        sched.apply_re_age_up_to(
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
            advance_dsi_to(&mut bal_mod_reopens_dsi, sched, 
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
        let pre_deposit_stretch_carry = dsi_stretch_carry;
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
            sched.principal_moves.push((effective_accrual_date, -(before_dep_adj_p - dsi_principal)));
        }
        // #362: Today's payment goes to the bills as they are after today's `RE_AGE` (#280).
        if paid_off_date.is_none() && re_age_events.iter().any(|e| e.0 == effective_accrual_date) {
            sched.rebuild_before_payments(
                effective_accrual_date, &mut live_recalc_idx, &mut live_recalc_occurred, &mut active_regular_pmt,
                LiveRecalcContext {
                    real_principal: dsi_principal,
                    interest_to: Some((dsi_cursor, dsi_unpaid_interest, dsi_at_end_deferred_int)),
                    bal_mods_applied: dsi_bal_mod_idx,
                    cur_set_aside: set_aside_cents,
                    future_unpaid_dated_fees: 0,
                    future_opening_int: 0,
                    future_int_credit: 0,
                    dsi_carry: if input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod { dsi_wbp_state.to_carry() } else { dsi_stretch_carry },
                },
                &mut bills, &bill_dates, &mut deferred_carried_after, &mut next_bill_carried_after,
                &mut at_end_carried_after, &period_anchor_days, &is_io_bill,
            )?;
        }
        let _ = try_close_dsi_by_credit_on(&mut bal_mod_reopens_dsi, sched, 
            effective_accrual_date, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
            &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx, &mut int_adj_idx,
            &mut dsi_wbp_state, &mut dsi_stretch_carry, &mut set_aside_cents,
            &mut unused_interest_credit_cents, &mut paid_off_date, &mut dsi_prin_timeline,
            &mut bills, &bill_dates, &dated_fees, &mut accrual_lines, &mut warnings,
        )?;
        // Refresh IO bills on real principal before reconciling payment (#97)
        for (md, amt) in bal_mod_reopens_dsi.drain(..) {
            if let Some(po_d) = paid_off_date {
                settled_on_any = settled_on_any.or(Some(po_d));
                reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                sched.reopened_by_advance = true;
                sched.advance_payments.remove(&md);
                paid_off_date = None;
                unused_interest_credit_cents = 0;
                rebuild_reopened_bills_after_payoff(
                    po_d, md, amt, 0, true, false, active_regular_pmt,
                    input.billing_model, input.convention, input.rounding_mode,
                    use_anchor_for_conv, effective_first_anchor,
                    effective_base_rate_m, rate_overrides_m, &sched.anchor_schedule,
                    &period_anchor_days, &sched.period_freqs, &sched.period_sm_pairs, sched.active_freq,
                    active_sm_pair, false, &mut bills, &bill_dates,
                    &mut deposit_traces, &mut bill_reopen_due_floor, rate_timeline,
                )?;
            }
        }
        refresh_dsi_io_bills(sched, &dsi_prin_timeline, &mut bills, &bill_dates, &is_io_bill, &period_anchor_days)?;
        if paid_off_date.is_some()
            && (dsi_principal > 0
                || set_aside_cents > 0
                || dsi_unpaid_interest > 0
                || dsi_at_end_deferred_int > 0
                || sum_unpaid_fees_at(*eff, &bills, &bill_dates, &dated_fees)? > 0)
        {
            paid_off_date = None;
        }

        // Snapshot bill remaining balances BEFORE this deposit for #48 fee-gap check
        let bill_rem_before: Vec<i64> = bills.iter().map(|b| b.remaining_due_cents).collect();
        if applied_now && net_cash > 0 {
            let snap_carry = if input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod {
                dsi_wbp_state.to_carry()
            } else {
                pre_deposit_stretch_carry
            };
            sched.snapshot_recalc_balance_before_payments(
                *eff,
                live_recalc_idx,
                dsi_principal,
                dsi_unpaid_interest,
                snap_carry,
                &bills,
                &bill_dates,
            )?;
            sched.snapshot_modify_keep_before_payments(
                *eff,
                modify_idx,
                dsi_principal,
                dsi_unpaid_interest,
                set_aside_cents,
                &bills,
                &bill_dates,
                &deferred_carried_after,
                &next_bill_carried_after,
                &at_end_carried_after,
                Some(dsi_at_end_deferred_int),
            )?;
        }

        let loan_prin_before = dsi_principal;
        let mut remaining = net_cash;
        let mut dep_fees = 0i64;
        let mut early_bill_fees = 0i64;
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
                calc_origination_fee_rebate(input, start, bill_dates.iter().map(|&(_, d)| d), *eff)?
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
                            // #366: The regular amount already paid this bill before it opened: its fee is no part of what a later bill is short of.
                            early_bill_fees = checked_add_i64(early_bill_fees, fee_beyond_bill(b, pf), "earlyBillFeesCents")?;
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
        let dated_fees_this_dep = checked_add_i64(
            (dep_fees - per_term_fees_this_dep).max(0),
            early_bill_fees,
            "datedFeesThisDepCents",
        )?;
        let mut bill_budget = if is_principal_only {
            // Issue #36 / Loan A6: principal-only payment never satisfies an installment bill
            0i64
        } else {
            // Issue #48: apply interest + principal cash to bills first; dated fees ONLY fill fee-created gaps!
            checked_add_i64(dep_int, dep_prin, "dsiBillBudgetCents")?.max(0)
        };

        let paid_on = eff.to_iso();
        if !is_principal_only {
            let _ = sched.unwind_same_day_fee_gaps(*eff, &mut bills);
        }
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
            let _ = sched.credit_dated_fee_gaps(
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
        sched.principal_beyond_bills(*eff, excess_prin_reported);
        let on_due = bill_allocs
            .iter()
            .filter(|a| Ymd::parse(&a.due_date).is_some_and(|d| d <= *eff))
            .fold((0i64, 0i64), |(i, p), a| {
                (i.saturating_add(a.allocated_interest_cents), p.saturating_add(a.allocated_principal_cents))
            });
        sched.paid_beyond_due_bills(*eff, dep_int, dep_prin, on_due, 1);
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
        sched.mark_later_skip_months(ref_d, &bills, &bill_dates);
        while dsi_rf_lc_idx < dsi_lifecycle_dates.len() && dsi_lifecycle_dates[dsi_rf_lc_idx] < ref_d {
            let d = dsi_lifecycle_dates[dsi_rf_lc_idx];
            dsi_rf_lc_idx += 1;
            if d >= dsi_cursor {
                advance_dsi_to(&mut bal_mod_reopens_dsi, sched, 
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
                apply_forgiveness_up_to(&mut bal_mod_reopens_dsi, sched, 
                    fd, true, &mut forgive_idx, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                    &mut dsi_at_end_deferred_int, &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                    &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut total_forgiven_cents, &mut written_off_small_balance_cents,
                    &mut paid_off_date, &mut dated_fees, &mut bills, &mut dsi_prin_timeline, &mut set_aside_cents,
                    &mut accrual_lines,
                )?;
            }
            while forgive_idx < forgive_events.len()
                && forgive_events[forgive_idx].0 <= d
                && setup.small_balance_wo_change_idx == Some(forgive_events[forgive_idx].1)
            {
                let fd = forgive_events[forgive_idx].0;
                apply_forgiveness_up_to(&mut bal_mod_reopens_dsi, sched, 
                    fd, false, &mut forgive_idx, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                    &mut dsi_at_end_deferred_int, &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                    &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut total_forgiven_cents, &mut written_off_small_balance_cents,
                    &mut paid_off_date, &mut dated_fees, &mut bills, &mut dsi_prin_timeline, &mut set_aside_cents,
                    &mut accrual_lines,
                )?;
            }
            apply_dsi_cap_and_set_aside_up_to(&mut bal_mod_reopens_dsi, sched, 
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
                    advance_dsi_to(&mut bal_mod_reopens_dsi, sched, 
                        d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                        &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                        &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut dsi_prin_timeline,
                        &mut accrual_lines,
                    )?;
                }
                apply_int_adjs_up_to(d, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest)?;
                sched.settle_modify_phase_a(
                    mi, &mut dsi_principal, &mut dsi_unpaid_interest,
                    Some(&mut dsi_at_end_deferred_int), &mut set_aside_cents,
                    &mut total_forgiven_cents, &mut total_capitalized_principal_cents,
                    &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents,
                )?;
                dsi_stretch_carry = None;
            }
            // Keep `anchor_schedule` synchronized for `FREQUENCY` events occurring before a forward refund (#205, #260).
            sched.sync_frequency_anchors_up_to(
                d,
                frequency_events,
                frequency_idx,
                post_last_bill_anchor,
                active_sm_pair,
                &bill_dates,
                opening_parsed.as_ref().and_then(|po| po.current_period_start),
                schedule_start,
            );
            if dsi_principal != before_p {
                dsi_stretch_carry = None;
                dsi_prin_timeline.push((d, dsi_principal));
                sched.principal_moves.push((d, dsi_principal - before_p));
            }
        }
        if ref_d >= dsi_cursor {
            advance_dsi_to(&mut bal_mod_reopens_dsi, sched, 
                ref_d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut dsi_prin_timeline,
                &mut accrual_lines,
            )?;
        }
        for (md, amt) in bal_mod_reopens_dsi.drain(..) {
            if let Some(po_d) = paid_off_date {
                settled_on_any = settled_on_any.or(Some(po_d));
                reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                sched.reopened_by_advance = true;
                sched.advance_payments.remove(&md);
                paid_off_date = None;
                unused_interest_credit_cents = 0;
                rebuild_reopened_bills_after_payoff(
                    po_d, md, amt, 0, true, false, active_regular_pmt,
                    input.billing_model, input.convention, input.rounding_mode,
                    use_anchor_for_conv, effective_first_anchor,
                    effective_base_rate_m, rate_overrides_m, &sched.anchor_schedule,
                    &period_anchor_days, &sched.period_freqs, &sched.period_sm_pairs, sched.active_freq,
                    active_sm_pair, false, &mut bills, &bill_dates,
                    &mut deposit_traces, &mut bill_reopen_due_floor, rate_timeline,
                )?;
            }
        }
        let was_paid_off = dsi_principal == 0 && set_aside_cents == 0 && dsi_unpaid_interest <= 0;
        // Refunds of one payoff that follow one another are one refund: the bills carry all of it (#279).
        let due_unpaid = bills.iter().zip(bill_dates.iter()).any(|(b, &(_, d))| d <= ref_d && b.remaining_due_cents > 0);
        let goes_on = refund_chain.filter(|chain| {
            !was_paid_off
                && !due_unpaid
                && chain.changes_seen == dsi_bal_mod_idx
                && !dsi_lifecycle_dates.iter().any(|&d| chain.last_refund <= d && d < ref_d)
                && bill_dates.last().is_some_and(|&(_, d)| d > ref_d)
        });
        let nsc_rf = sched.non_slice_credits_for(&bills);
        sync_bill_payment_slices_to_totals(&mut bills, &mut deposit_traces, &nsc_rf);
        split_bill_lines_like_payments(&mut bills, &mut deposit_traces, Some(input), &[]);
        let due_before = paid_on_due_bills(&bills, &bill_dates, ref_d);
        let rf_out = apply_cash_refund_event(
            input,
            ref_d,
            &rf_ev.refund,
            rf_ev.linked_dep_id.as_deref(),
            rf_ev.adhoc_dep,
            was_paid_off || goes_on.is_some(),
            dsi_principal,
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
        let due_after = paid_on_due_bills(&bills, &bill_dates, ref_d);
        let on_due = (
            due_before.0.saturating_sub(due_after.0).max(0),
            due_before.1.saturating_sub(due_after.1).max(0),
        );
        sched.paid_beyond_due_bills(ref_d, rf_out.rev_int, rf_out.rev_prin, on_due, -1);
        let (mut rev_prin, mut rev_int) = (rf_out.rev_prin, rf_out.rev_int);
        reconcile_refund_against_interest_credit_traces(
            &mut deposit_traces,
            &mut bills,
            &mut rev_prin,
            &mut rev_int,
        )?;
        if rev_prin > 0 || rev_int > 0 {
            let po_prev = paid_off_date;
            if was_paid_off && settled_on_any.is_none() {
                settled_on_any = po_prev.or(Some(ref_d));
            }
            if was_paid_off {
                reopened_on_any = Some(reopened_on_any.map_or(ref_d, |e| e.max(ref_d)));
                paid_off_date = None;
                unused_interest_credit_cents = 0;
            }
            dsi_principal = checked_add_i64(dsi_principal, rev_prin, "dsiRefundPrin")?;
            dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, rev_int, "dsiRefundInt")?;
            if rev_prin > 0 {
                dsi_stretch_carry = None;
                dsi_prin_timeline.push((ref_d, dsi_principal));
                sched.principal_moves.push((ref_d, rev_prin));
            }
            refund_chain = if was_paid_off {
                Some(RefundChain {
                    paid_off_on: po_prev.unwrap_or(ref_d),
                    last_refund: ref_d,
                    changes_seen: dsi_bal_mod_idx,
                    interest: 0,
                })
            } else {
                goes_on.map(|chain| RefundChain { last_refund: ref_d, ..chain })
            };
            if let Some(chain) = refund_chain {
                let (open_prin, open_int) = if was_paid_off {
                    (rev_prin, rev_int)
                } else {
                    (dsi_principal, dsi_unpaid_interest.max(0))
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
            } else if rev_prin > 0 {
                refresh_dsi_io_bills(sched, &dsi_prin_timeline, &mut bills, &bill_dates, &is_io_bill, &period_anchor_days)?;
            }
        }
    }
    while dsi_lc_idx < dsi_lifecycle_dates.len() && dsi_lifecycle_dates[dsi_lc_idx] <= snapshot {
        let d = dsi_lifecycle_dates[dsi_lc_idx];
        dsi_lc_idx += 1;
        reopen_by_advance_up_to!(d);
        run_dsi_lifecycle_day(d, sched, &mut bal_mod_reopens_dsi, &mut forgive_idx, &mut int_adj_idx, &mut cap_idx, &mut sa_idx, &mut re_age_idx, &mut modify_idx, &mut frequency_idx, &mut live_recalc_idx, &mut live_recalc_occurred, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int, &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx, &mut dsi_wbp_state, &mut dsi_stretch_carry, &mut set_aside_cents, &mut total_capitalized_principal_cents, &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents, &mut total_forgiven_cents, &mut written_off_small_balance_cents, &mut total_overpayment_cents, &mut unused_interest_credit_cents, &mut paid_off_date, &mut active_regular_pmt, &mut active_sm_pair, &mut post_last_bill_anchor, &mut bills, &mut bill_dates, &mut deferred_carried_after, &mut next_bill_carried_after, &mut at_end_carried_after, &mut period_anchor_days, &mut is_io_bill, &mut dsi_prin_timeline, &mut dated_fees, &mut accrual_lines, &mut deposit_traces, &mut modifications_records, &mut warnings)?;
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
                    advance_dsi_to(&mut bal_mod_reopens_dsi, sched, 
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
    // Measure post-maturity interest from the term's last due date (ADR 0016, #246):
    // that is the bill `#15 Case 1` places residual shortfall on.
    let term_last_due_dsi = bill_dates.last().map(|&(_, d)| d);
    let cursor_before_adv = dsi_cursor;
    let ui_before_adv = dsi_unpaid_interest;
    let ui_at_last_due = if let Some(ld) = term_last_due_dsi {
        if ld < snapshot && cursor_before_adv < ld && dsi_principal > 0 {
            let mut p = dsi_principal;
            let mut ui = dsi_unpaid_interest;
            let mut ae = dsi_at_end_deferred_int;
            let mut ae_rel = dsi_at_end_released;
            let mut cur = dsi_cursor;
            let mut bm = dsi_bal_mod_idx;
            let mut wbp = dsi_wbp_state.clone();
            let mut sc = dsi_stretch_carry;
            let mut tl = dsi_prin_timeline.clone();
            let mut scratch_reopens = Vec::new();
            let mut scratch_lines = Vec::new();
            advance_dsi_to(
                &mut scratch_reopens,
                sched,
                ld,
                &mut p,
                &mut ui,
                &mut ae,
                &mut ae_rel,
                &mut cur,
                &mut bm,
                &mut wbp,
                &mut sc,
                &bill_dates,
                &mut tl,
                &mut scratch_lines,
            )?;
            Some(ui)
        } else {
            None
        }
    } else {
        None
    };
    if snapshot >= dsi_cursor {
        advance_dsi_to(&mut bal_mod_reopens_dsi, sched, 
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
    if let Some(ld) = term_last_due_dsi {
        if ld < snapshot {
            let base_ui = if cursor_before_adv >= ld {
                ui_before_adv
            } else {
                ui_at_last_due.unwrap_or(dsi_unpaid_interest)
            };
            run.post_maturity_interest_cents = dsi_unpaid_interest.saturating_sub(base_ui).max(0);
        }
    }
    apply_int_adjs_up_to(
        snapshot,
        &mut int_adj_idx,
        &mut dsi_principal,
        &mut dsi_unpaid_interest,
    )?;
    for (md, amt) in bal_mod_reopens_dsi.drain(..) {
        if let Some(po_d) = paid_off_date {
            settled_on_any = settled_on_any.or(Some(po_d));
            reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
            sched.reopened_by_advance = true;
            sched.advance_payments.remove(&md);
            paid_off_date = None;
            unused_interest_credit_cents = 0;
            rebuild_reopened_bills_after_payoff(
                po_d, md, amt, 0, true, false, active_regular_pmt,
                input.billing_model, input.convention, input.rounding_mode,
                use_anchor_for_conv, effective_first_anchor,
                effective_base_rate_m, rate_overrides_m, &sched.anchor_schedule,
                &period_anchor_days, &sched.period_freqs, &sched.period_sm_pairs, sched.active_freq,
                active_sm_pair, false, &mut bills, &bill_dates,
                &mut deposit_traces, &mut bill_reopen_due_floor, rate_timeline,
            )?;
        }
    }
    refresh_dsi_io_bills(sched, &dsi_prin_timeline, &mut bills, &bill_dates, &is_io_bill, &period_anchor_days)?;
    // Preserve unsplit stretch origin for non-additive THIRTY_360_US PER_PAYMENT projection (#108).
    // Valid only when nothing broke the stretch after the last deposit, or after the start when nothing was paid yet.
    let crossed_skip_window = sched.waived_skip_intervals
        .iter()
        .chain(sched.at_end_skip_intervals.iter())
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
            dsi_carry: if input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod {
                dsi_wbp_state.to_carry()
            } else {
                dsi_stretch_carry
            },
        }
    };
    sched.take_advance_payment(snapshot, &mut active_regular_pmt);
    closing_regular_pmt = active_regular_pmt;
    sched.apply_live_recalc_up_to(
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
            sched.io_asks(li, &bills, &is_io_bill).1.max(0)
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
    // Issue #76 & #319 6b: emit exact rational carry at snapshot (preserving WithinBillingPeriod
    // and KeepFraction state even when a rate transition occurs on snapshot).
    let has_rate_change_on_snapshot = rate_overrides_m.iter().any(|&(d, _)| d == snapshot);
    dsi_closing_carry = if dsi_principal <= 0 {
        None
    } else if input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod {
        dsi_wbp_closing_state = Some(dsi_wbp_state.clone());
        dsi_wbp_state.to_carry()
    } else if has_rate_change_on_snapshot
        && input.interest_rounding_rule != DsiInterestRoundingRule::KeepFraction
    {
        None
    } else {
        dsi_stretch_carry
    };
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
    if dsi_principal > 0
        || set_aside_cents > 0
        || dsi_unpaid_interest > 0
        || dsi_at_end_deferred_int > 0
        || sum_unpaid_fees_at(snapshot, &bills, &bill_dates, &dated_fees)? > 0
    {
        paid_off_date = None;
    }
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
