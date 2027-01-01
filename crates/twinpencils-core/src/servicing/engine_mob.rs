use super::helpers::*;
use super::late_fees::*;
use super::rate_timeline::*;
use super::refunds_and_reopen::*;
use super::schedule_state::*;
use super::setup::*;
use super::types::*;
use crate::calendar::{days_across_anchors, DayCountConvention};
use crate::date::Ymd;
use crate::dsi::AccrualStretchLine;
use crate::rounding::round_rational;
use crate::{checked_add_i64, checked_sub_i64, i128_to_i64_checked, MAX_MONETARY_CENTS};

#[allow(unused_variables, unused_mut, unused_assignments)]
pub(super) fn run_mob_engine(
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
    let mut mob_closing_split_deltas = std::mem::take(&mut run.mob_closing_split_deltas);
    let mut mob_closing_charged_ahead = std::mem::take(&mut run.mob_closing_charged_ahead);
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
    let mut mob_next_bill_idx = onboarding_unpaid_count;
    let mut mob_last_assessed_date = sched.opening_charged_through.unwrap_or(schedule_start);
    let opening_mob_anchor = mob_last_assessed_date;
    // #319 Point 3: when `opening.currentPeriodSplitDeltas` is present (and no rate/suspension/anchor
    // change complicates the pre-handoff span), replay exact mid-period balance deltas from
    // `opening_mob_anchor` instead of collapsing them into a rounded pre-split integer!
    let opening_mob_deltas: Vec<(Ymd, i64)> = opening_parsed
        .as_ref()
        .and_then(|po| {
            if po.op.current_period_split_deltas.is_empty() {
                return None;
            }
            if rate_timeline.has_suspension_in(opening_mob_anchor, po.as_of)
                || rate_overrides_m
                    .iter()
                    .any(|&(rd, _)| rd > opening_mob_anchor && rd <= po.as_of)
            {
                return None;
            }
            let mut out = Vec::with_capacity(po.op.current_period_split_deltas.len());
            for item in &po.op.current_period_split_deltas {
                let d = Ymd::parse(&item.date)?;
                if d > opening_mob_anchor && d <= po.as_of && item.delta_cents != 0 {
                    out.push((d, item.delta_cents));
                }
            }
            (!out.is_empty()).then_some(out)
        })
        .unwrap_or_default();
    let opening_mob_split: Option<(Ymd, i64, Option<i64>)> = if !opening_mob_deltas.is_empty() {
        None
    } else {
        opening_parsed.as_ref().and_then(|po| {
            let sd_str = po.op.current_period_split_date.as_deref()?;
            let sd = Ymd::parse(sd_str)?;
            let pre = po.op.current_period_pre_split_interest_cents?;
            if sd >= opening_mob_anchor && sd <= po.as_of {
                Some((sd, pre, po.op.current_period_pre_split_whole_share_interest_cents))
            } else {
                None
            }
        })
    };
    let mob_due_date_mode = input.regular_payments_count_from == RegularPaymentCountRule::DueDate;
    let init_bd_known = sched.bill_dates_known_on(schedule_start, &bill_dates);
    while mob_next_bill_idx < bill_dates.len()
        && (init_bd_known[mob_next_bill_idx].1 <= schedule_start
            || (init_bd_known[mob_next_bill_idx].1 <= mob_last_assessed_date
                && (!mob_due_date_mode || bills[mob_next_bill_idx].remaining_due_cents == 0)))
    {
        mob_next_bill_idx += 1;
    }
    // #381 Point 3: A partially-paid-ahead bill whose due date moved past `opening.interestChargedThrough`
    // was already assessed early before hand-over (signaled by `currentPeriodPaid/UnpaidInterestCents`).
    // Advance past it so it is never assessed a second time.
    if mob_next_bill_idx == onboarding_unpaid_count
        && mob_next_bill_idx < bill_dates.len()
        && opening_parsed.as_ref().is_some_and(|po| {
            (po.op.current_period_paid_interest_cents.is_some()
                || po.op.current_period_unpaid_interest_cents.is_some())
                && (init_bd_known[mob_next_bill_idx].1 > mob_last_assessed_date
                    || (init_bd_known[mob_next_bill_idx].1 == mob_last_assessed_date
                        && po.op.paid_ahead_cents > 0
                        && (is_io_bill.get(mob_next_bill_idx).copied().unwrap_or(false)
                            || po.op.open_billed_principal_cents.unwrap_or(0) > 0)))
        })
    {
        mob_next_bill_idx += 1;
    }
    let mut mob_forgive_idx = 0usize;
    let mut mob_int_adj_idx = 0usize;
    let mut mob_cap_idx = 0usize;
    let mut mob_sa_idx = 0usize;
    // #187 Small #12: Track bills pre-assessed early inside `early_payment_window_days` so a full refund
    // before the bill's due date unwinds the premature whole-month interest assessment cleanly.
    // Tuple: (bi, prev_last_assessed, delta_ui, delta_ae, delta_ob, lines_start, lines_end, cap_idx, sa_idx, forgive_idx, charge)
    type MobEarlyAssessedEntry = (usize, Ymd, i64, i64, i64, usize, usize, usize, usize, usize, ChargedAhead);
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
    let mut mob_bal_mod_history: Vec<(Ymd, i64, bool)> = opening_mob_deltas
        .iter()
        .map(|&(d, a)| (d, a, true))
        .collect();
    let mut mob_paid_off_early = false;
    let rate_overrides_snap: Vec<(Ymd, i64)> = rate_overrides_m
        .iter()
        .copied()
        .filter(|&(rd, _)| rd <= snapshot)
        .collect();
    let mob_period_by_days = input.partial_months.period_length_is_by_days();
    let mob_extra_by_days_default = input.partial_months.extra_principal_is_by_days();
    let init_mob_open_billed: i64 = if mob_due_date_mode {
        opening_parsed
            .as_ref()
            .filter(|po| po.op.payments_left > 0)
            .map(|po| {
                po.op.open_billed_principal_cents.unwrap_or_else(|| po.op.unpaid_bills_principal())
            })
            .unwrap_or(0)
            .min(dsi_principal)
    } else {
        0
    };
    let mut mob_open_billed_prin: i64 = init_mob_open_billed;
    let mob_basis = |mob_open_billed_prin: i64, prin: i64, next_bi: usize, total_bills: usize| -> i64 {
        if !mob_due_date_mode || next_bi >= total_bills {
            prin
        } else {
            mob_unbilled_principal(prin, mob_open_billed_prin)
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

    // #361, #376: The bills that are open on `d` are withdrawn by an agreement (`RE_AGE`): their principal earns interest again from `d` on.
    // A bill due after `d` that was paid in part already stays, and the open rest of it is still billed.
    let release_mob_open_billed = |d: Ymd,
                                   open_billed: &mut i64,
                                   prin: i64,
                                   next_bi: usize,
                                   b_list: &[ServicingBill],
                                   bd_list: &[(Ymd, Ymd)],
                                   mod_hist: &mut Vec<(Ymd, i64, bool)>| {
        let later = b_list
            .iter()
            .zip(bd_list)
            .take(next_bi)
            .filter(|(_, &(_, due))| due > d)
            .map(|(b, _)| {
                (b.remaining_due_cents - (b.scheduled_fees_cents - b.paid_fees_cents).max(0)).max(0)
            })
            .fold(0i64, i64::saturating_add);
        let before = *open_billed;
        *open_billed = before.min(later);
        push_mob_basis_delta(mod_hist, d, prin, prin, before, *open_billed, true, None, 0);
    };

    let apply_mob_int_adjs_up_to = |mob_open_billed_prin: &mut i64, up_to: Ymd,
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
                    let old_ob = *mob_open_billed_prin;
                    *prin -= spill;
                    *unpaid_int += spill;
                    let new_ob = old_ob.min(*prin);
                    *mob_open_billed_prin = new_ob;
                    push_mob_basis_delta(
                        mod_hist, adj_d, before_p, *prin, old_ob, new_ob,
                        mob_extra_by_days_default, None, 0,
                    );
                }
            }
        }
        Ok(())
    };

    let mob_period_ppy_at = |sched: &ScheduleState<'_, '_>, bi: usize| -> u32 {
        sched.period_freqs
            .get(bi)
            .copied()
            .unwrap_or(sched.active_freq)
            .periods_per_year_u32()
    };
    let mut mob_sm_pair: [u8; 2] = active_sm_pair;
    // #192: A month skipped with `WAIVED` costs nothing from its first day on, including quotes,
    // payoffs, and changes before its due date.
    let in_waived_month = |sched: &ScheduleState<'_, '_>, from: Ymd, to: Ymd| {
        sched.waived_skip_intervals
            .iter()
            .any(|&(a, b)| a < to && b > from)
    };
    let wps_for_bill = |mob_sm_pair: [u8; 2], sched: &ScheduleState<'_, '_>, from_d: Ymd,
                        to_d: Ymd,
                        bi: usize,
                        b_list: &[ServicingBill],
                        bd_list: &[(Ymd, Ymd)],
                        pa_list: &[u8]|
     -> Option<(Ymd, Ymd, u32, bool)> {
        let b = b_list.get(bi)?;
        let p_due = bd_list.get(bi)?.1;
        let p_start = Ymd::parse(&b.period_start)?;
        let pf = sched.period_freqs.get(bi).copied().unwrap_or(sched.active_freq);
        let p_anc = pa_list.get(bi).copied().unwrap_or(effective_first_anchor);
        let p_pair = sched.period_sm_pairs.get(bi).copied().unwrap_or(mob_sm_pair);
        mob_whole_period_share_at(
            from_d,
            to_d,
            p_start,
            p_due,
            pf,
            p_anc,
            p_pair,
            sched.mob_forced_by_days.contains(&b.bill_no) || in_waived_month(sched, p_start, p_due),
            rate_timeline.has_suspension_in(p_start, p_due),
            !mob_period_by_days && mob_extra_by_days_default,
        )
    };
    let mob_interest_by_days = |mob_sm_pair: [u8; 2], sched: &ScheduleState<'_, '_>, from_d: Ymd,
                                to_d: Ymd,
                                prin_at_to: i64,
                                mod_hist: &[(Ymd, i64, bool)],
                                cap_whole_period_ppy: Option<u32>,
                                whole_period_share: Option<(Ymd, Ymd, u32, bool)>,
                                lines_opt: Option<&mut Vec<AccrualStretchLine>>,
                                note: &str,
                                split_out: Option<&mut Option<(Ymd, i64, Option<i64>)>>|
     -> Result<i64, String> {
        if prin_at_to <= 0 || to_d <= from_d {
            return Ok(0);
        }
        // After the last due date no whole month follows, so a new rate counts from its own date too (#141, #284).
        let past_last_due = sched.last_due.is_some_and(|last| from_d >= last);
        let (has_mid_split, eff_base_for_stub, eff_rates_for_stub) = mob_period_rate_plan(
            rate_timeline,
            &rate_overrides_snap,
            effective_base_rate_m,
            from_d,
            to_d,
            mob_period_by_days || past_last_due,
            None,
        );
        let start_rate_m = eff_base_for_stub;
        let mob_ppy = cap_whole_period_ppy.unwrap_or_else(|| {
            sched.period_freqs
                .last()
                .copied()
                .unwrap_or(sched.active_freq)
                .periods_per_year_u32()
        });
        let active_open_split: Option<(Ymd, i64)> = opening_mob_split
            .filter(|&(sd, _, _)| from_d == opening_mob_anchor && to_d >= sd)
            .map(|(sd, pre_dc, pre_wps)| {
                (sd, if whole_period_share.is_some() { pre_wps.unwrap_or(pre_dc) } else { pre_dc })
            });
        let cap_allowed = !mob_period_by_days || from_d.days_between(to_d) < std_period_min_days(mob_ppy);
        let whole_month_cap = if cap_allowed && !has_mid_split && active_open_split.is_none() && cap_whole_period_ppy.is_some() {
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
                &sched.anchor_schedule,
                mob_ppy,
                whole_period_share,
                None,
                Some(note),
            )?;
            if let Some(cap) = whole_month_cap {
                acc = acc.min(cap);
            }
            let has_anchor_in_span = (mob_period_by_days || past_last_due || cap_whole_period_ppy.is_none())
                && matches!(
                    input.convention,
                    DayCountConvention::Thirty360
                        | DayCountConvention::Thirty360Us
                        | DayCountConvention::ActualActualIcma
                ) && {
                let sched = &sched.anchor_schedule;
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
                            &sched.anchor_schedule,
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
                    days: days_across_anchors(from_d, to_d, input.convention, effective_anchor_opt, &sched.anchor_schedule),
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
                    &sched.anchor_schedule,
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
                &sched.anchor_schedule,
                ppy_u32,
                whole_period_share,
                lines_mut,
                Some(note),
            )?;
            total_stub = checked_add_i64(total_stub, acc, "mobPartialStubCents")?;
        }
        if ((!mob_period_by_days && !mob_extra_by_days_default)
            || from_d.days_between(to_d) < std_period_min_days(mob_ppy))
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
            let has_anchor_in_tail = sched.anchor_schedule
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
                        &sched.anchor_schedule,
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
    let compute_mob_partial_stub_with_split = |mob_sm_pair: [u8; 2], sched: &ScheduleState<'_, '_>, from_d: Ymd,
                                               to_d: Ymd,
                                               prin_at_to: i64,
                                               mod_hist: &[(Ymd, i64, bool)],
                                               cap_whole_period_ppy: Option<u32>,
                                               whole_period_share: Option<(Ymd, Ymd, u32, bool)>,
                                               mut lines_opt: Option<&mut Vec<AccrualStretchLine>>,
                                               note: &str,
                                               split_out: Option<&mut Option<(Ymd, i64, Option<i64>)>>|
     -> Result<i64, String> {
        if !in_waived_month(sched, from_d, to_d) {
            return mob_interest_by_days(mob_sm_pair, sched, 
                from_d, to_d, prin_at_to, mod_hist, cap_whole_period_ppy, whole_period_share, lines_opt, note, split_out,
            );
        }
        let mut months: Vec<(Ymd, Ymd)> = sched.waived_skip_intervals.clone();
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
                let charged = mob_interest_by_days(mob_sm_pair, sched, 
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
    let compute_mob_partial_stub = |mob_sm_pair: [u8; 2], sched: &ScheduleState<'_, '_>, from_d: Ymd,
                                    to_d: Ymd,
                                    prin_at_to: i64,
                                    mod_hist: &[(Ymd, i64, bool)],
                                    cap_whole_period_ppy: Option<u32>,
                                    whole_period_share: Option<(Ymd, Ymd, u32, bool)>,
                                    lines_opt: Option<&mut Vec<AccrualStretchLine>>,
                                    note: &str|
     -> Result<i64, String> {
        compute_mob_partial_stub_with_split(mob_sm_pair, sched, 
            from_d, to_d, prin_at_to, mod_hist, cap_whole_period_ppy, whole_period_share, lines_opt, note, None,
        )
    };
    // Months an early payment was charged for before the hand-over. A snapshot that doesn't say what was
    // charged is read as charged by days on the balance handed over.
    let mut opening_charged_ahead: Vec<ChargedAhead> = Vec::new();
    if let Some(po) = opening_parsed.as_ref().filter(|_| input.credit_unused_days_on_payoff.is_on() || mob_period_by_days) {
        for pp in &po.op.prepaid_future_periods {
            if let (Some(from), Some(due)) = (Ymd::parse(&pp.period_start), Ymd::parse(&pp.due_date)) {
                opening_charged_ahead.push(ChargedAhead {
                    paid_on: pp.charged_on.as_deref().and_then(Ymd::parse).unwrap_or(po.as_of),
                    from,
                    due,
                    principal: pp.opening_balance_cents,
                    interest: pp.paid_interest_cents,
                    changes_seen: 0,
                });
            }
        }
        if opening_charged_ahead.is_empty() && input.credit_unused_days_on_payoff.is_on() && opening_mob_anchor > po.as_of {
            let principal = mob_basis(mob_open_billed_prin, dsi_principal, mob_next_bill_idx, bill_dates.len());
            let interest = compute_mob_partial_stub(
                mob_sm_pair, sched, po.as_of, opening_mob_anchor, principal, &[], None, None, None, "",
            )?;
            opening_charged_ahead.push(ChargedAhead {
                paid_on: po.as_of,
                from: po.as_of,
                due: opening_mob_anchor,
                principal,
                interest,
                changes_seen: 0,
            });
        }
    }
    // #327 item 2: When a BY_DAYS rate change falls inside a period charged ahead before hand-over,
    // adjust unpaid interest by the difference once that rate change is effective (<= snapshot).
    if mob_period_by_days {
        for c in &mut opening_charged_ahead {
            if c.interest > 0 && rate_overrides_snap.iter().any(|&(rd, _)| rd > c.from && rd < c.due) {
                let new_int = compute_mob_partial_stub(
                    mob_sm_pair,
                    sched,
                    c.from,
                    c.due,
                    c.principal,
                    &[],
                    None,
                    None,
                    Some(&mut accrual_lines),
                    "Monthly-on-balance BY_DAYS rate change in pre-assessed period",
                )?;
                let delta = checked_sub_i64(new_int, c.interest, "mobRateDiffCents")?;
                if delta != 0 {
                    dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, delta, "mobRateDiffCents")?;
                    c.interest = new_int;
                }
            }
        }
    }
    // What a payoff on `day` gives back of the months charged ahead: each month is paid for through `day`,
    // on the balance it was charged on (#74).
    let unused_days_credit = |mob_sm_pair: [u8; 2], sched: &ScheduleState<'_, '_>, day: Ymd,
                              early: &[MobEarlyAssessedEntry],
                              mod_hist: &[(Ymd, i64, bool)]|
     -> Result<i64, String> {
        let mut credit = 0i64;
        for c in opening_charged_ahead.iter().chain(early.iter().map(|e| &e.10)) {
            let unused = c.unused_on(day, input.credit_unused_days_on_payoff, |c| {
                compute_mob_partial_stub(
                    mob_sm_pair, sched, c.from, day, c.principal, &mod_hist[..c.changes_seen],
                    Some(sched.active_freq.periods_per_year_u32()), None, None, "",
                )
            })?;
            credit = checked_add_i64(credit, unused, "unusedInterestCreditCents")?;
        }
        Ok(credit)
    };
    // Legacy fallback (#158): when handed off in mid-month without `currentPeriodSplitDate`,
    // honor the snapshot's own `accruedSinceDueDateCents` relative to today's principal.
    if opening_mob_split.is_none() && opening_mob_deltas.is_empty() {
        if let Some(po) = &opening_parsed {
            let next_due = bill_dates.get(mob_next_bill_idx).map(|&(_, d)| d);
            let is_io = is_io_bill.get(mob_next_bill_idx).copied().unwrap_or(false);
            if po.op.accrued_since_due_date_cents > 0
                && !is_io
                && next_due.is_some_and(|d| po.as_of < d)
                && !in_waived_month(sched, mob_last_assessed_date, po.as_of)
            {
                let wps = wps_for_bill(mob_sm_pair, sched, mob_last_assessed_date, po.as_of, mob_next_bill_idx, &bills, &bill_dates, &period_anchor_days);
                let on_todays_principal =
                    compute_mob_partial_stub(mob_sm_pair, sched, mob_last_assessed_date, po.as_of, mob_basis(mob_open_billed_prin, dsi_principal, mob_next_bill_idx, bill_dates.len()), &[], Some(mob_period_ppy_at(sched, mob_next_bill_idx)), wps, None, "")?;
                dsi_unpaid_interest = checked_add_i64(
                    dsi_unpaid_interest,
                    po.op.accrued_since_due_date_cents - on_todays_principal,
                    "mobOpeningStubCents",
                )?;
            }
        }
    }
    let assess_mob_bill = |mob_open_billed_prin: &mut i64, mob_sm_pair: [u8; 2], sched: &mut ScheduleState<'_, '_>, bi: usize,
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
                           lines: &mut Vec<AccrualStretchLine>,
                           paid_now: i64,
                           adj_from: usize|
     -> Result<(), String> {
        let due_d = bd_list[bi].1;
        let period_start = *last_assessed;
        let sched_period = b_list[bi].bill_no;
        let is_skipped = sched.skipped_set.contains(&sched_period);
        let skip_rule = sched.skip_interest_rule_by_period.get(&sched_period).copied();
        if is_skipped && skip_rule == Some(SkipInterestRule::Waived) {
            *last_assessed = (*last_assessed).max(due_d);
            return Ok(());
        }
        let mut assessed_mi = 0i64;
        let basis = if mob_due_date_mode {
            mob_unbilled_principal(prin, *mob_open_billed_prin)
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
                rate_timeline,
                &rate_overrides_snap,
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
            let period_freq = sched.period_freqs.get(bi).copied().unwrap_or(sched.active_freq);
            let period_ppy = period_freq.periods_per_year_u32();
            let is_whole_standard_period = period_freq.is_whole_period(
                period_start,
                due_d,
                anchor_for_period,
                sched.period_sm_pairs.get(bi).copied().unwrap_or(mob_sm_pair),
            );

            let has_opening_split = opening_mob_split.is_some() && period_start == opening_mob_anchor;
            // Issue #77, #107, #158 & #170: honor `periodLength` independently of `extraPrincipal`, always split on suspensions, carry mid-period handoff splits, and count partial first bills after mid-month MODIFY/FREQUENCY by days!
            let use_by_days = has_mid_split
                || (mob_period_by_days && !is_whole_standard_period)
                || has_split_bal
                || has_opening_split
                || in_waived_month(sched, period_start, due_d)
                || sched.mob_forced_by_days.contains(&sched_period);
            let monthly_int = if use_by_days {
                let past_last = sched.last_due.is_some_and(|last| period_start >= last);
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
                    sched.period_sm_pairs.get(bi).copied().unwrap_or(mob_sm_pair),
                    sched.mob_forced_by_days.contains(&sched_period) || in_waived_month(sched, period_start, due_d),
                    rate_timeline.has_suspension_in(period_start, due_d),
                    !mob_period_by_days && mob_extra_by_days_default,
                );
                compute_mob_partial_stub(mob_sm_pair, sched, 
                    period_start,
                    due_d,
                    by_days_basis,
                    mod_hist,
                    (!is_whole_standard_period && !sched.mob_forced_by_days.contains(&sched_period))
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
        // At maturity (`bi + 1 >= b_list.len()`), per ADR 0004 unpaid principal accrues on full balance again,
        // so clear `mob_open_billed_prin` so a later `RE_AGE` appending bills never leaves it stale (#361).
        if mob_due_date_mode {
            if !is_skipped && !is_io && bi + 1 < b_list.len() {
                // What the open bills ask for (without their fees) pays all unpaid interest first, also of months paid ahead; the rest is billed principal.
                // `paid_now`: what the payment being applied has already paid; the bills do not show it yet.
                let asked = b_list[..=bi]
                    .iter()
                    .map(|b| (b.remaining_due_cents - (b.scheduled_fees_cents - b.paid_fees_cents).max(0)).max(0))
                    .fold(0i64, i64::saturating_add);
                // Corrections dated up to the due date that are not in `unpaid_int` yet (from `adj_from` on).
                let waiting = parsed_int_adjs[adj_from..]
                    .iter()
                    .take_while(|a| a.0 <= due_d)
                    .map(|a| a.2.amount_cents)
                    .fold(0i64, i64::saturating_add);
                let unpaid = unpaid_int.saturating_add(waiting).max(0);
                let billed = asked.saturating_sub(paid_now).saturating_sub(unpaid);
                *mob_open_billed_prin = (*mob_open_billed_prin).max(billed).min(prin);
            } else if bi + 1 >= b_list.len() {
                *mob_open_billed_prin = 0;
            }
        }
        if let Some(own) = sched.skipped_month_int.get_mut(bi).filter(|_| is_io) {
            *own = assessed_mi;
        }
        if !is_skipped && is_io && !sched.io_closed.contains(&sched_period) {
            let (asked, _) = sched.io_asks(bi, b_list, io_flags);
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
        let nsc_mob = sched.non_slice_credits_for(b_list);
        rebalance_io_bills(
            b_list,
            io_flags,
            bi,
            allow_io_pull_back,
            input.fees_count_toward_delinquency,
            fees_last_outside_io,
            &nsc_mob,
        );
        *last_assessed = (*last_assessed).max(due_d);
        if *at_end_int > 0 && sched.last_due.is_some_and(|last| due_d >= last) {
            *unpaid_int = checked_add_i64(*unpaid_int, *at_end_int, "mobUnpaidInterestCents")?;
            *at_end_int = 0;
            *at_end_rel = true;
        }
        Ok(())
    };

    let mut bal_mod_reopens_mob: Vec<(Ymd, i64)> = Vec::new();
    let advance_mob_to = |mob_open_billed_prin: &mut i64, mob_sm_pair: [u8; 2], bal_mod_reopens_mob: &mut Vec<(Ymd, i64)>, sched: &mut ScheduleState<'_, '_>, target: Ymd,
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
                          lines: &mut Vec<AccrualStretchLine>,
                          adj_from: usize|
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
                    let old_ob = *mob_open_billed_prin;
                    *prin = checked_add_i64(*prin, amt, "mobPrincipalCents")?.max(0);
                    if *prin > MAX_MONETARY_CENTS {
                        return Err(format!("MonthlyOnBalance principal exceeds {}", MAX_MONETARY_CENTS));
                    }
                    let new_ob = old_ob.min(*prin);
                    *mob_open_billed_prin = new_ob;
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
                            bal_mod_reopens_mob.push((md, actual_delta));
                        }
                    } else if before_p == 0 && actual_delta > 0 {
                        bal_mod_reopens_mob.push((md, actual_delta));
                    }
                }
                (None, Some(_)) => {
                    let bi = *next_bi;
                    *next_bi += 1;
                    assess_mob_bill(mob_open_billed_prin, mob_sm_pair, sched, bi, *prin, unpaid_int, at_end_int, at_end_rel, last_assessed, mod_hist, b_list, bd_list, pa_list, io_flags, lines, 0, adj_from)?;
                }
                (Some(md), Some(dd)) => {
                    if md < dd {
                        let (_, amt) = bal_mods_as_of_snapshot[*m_idx];
                        *m_idx += 1;
                        let before_p = *prin;
                        let old_ob = *mob_open_billed_prin;
                        *prin = checked_add_i64(*prin, amt, "mobPrincipalCents")?.max(0);
                        if *prin > MAX_MONETARY_CENTS {
                            return Err(format!("MonthlyOnBalance principal exceeds {}", MAX_MONETARY_CENTS));
                        }
                        let new_ob = old_ob.min(*prin);
                        *mob_open_billed_prin = new_ob;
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
                            bal_mod_reopens_mob.push((md, actual_delta));
                        }
                    } else {
                        let bi = *next_bi;
                        *next_bi += 1;
                        assess_mob_bill(mob_open_billed_prin, mob_sm_pair, sched, bi, *prin, unpaid_int, at_end_int, at_end_rel, last_assessed, mod_hist, b_list, bd_list, pa_list, io_flags, lines, 0, adj_from)?;
                    }
                }
            }
        }
        Ok(())
    };

    // Issue #50: Advance MOB bills & adjustments up to `fd` BEFORE applying forgiveness,
    // include partial-month stub on charge-off (`f_rem`), and carry full `fi` interest credit forward!
    let apply_mob_forgiveness_up_to = |mob_open_billed_prin: &mut i64, mob_sm_pair: [u8; 2], bal_mod_reopens_mob: &mut Vec<(Ymd, i64)>, sched: &mut ScheduleState<'_, '_>, cutoff: Ymd,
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
                                       written_off_sb: &mut i64,
                                       closed: &mut Option<Ymd>,
                                       paid_early: &mut bool,
                                       df_list: &mut [DatedFeeState],
                                       b_list: &mut [ServicingBill],
                                       bd_list: &[(Ymd, Ymd)],
                                       pa_list: &[u8],
                                       io_flags: &[bool],
                                       lines: &mut Vec<AccrualStretchLine>,
                                       mob_early_assessed: &mut Vec<MobEarlyAssessedEntry>,
                                       unused_credit: &mut i64|
     -> Result<(), String> {
        while *f_idx < forgive_events.len()
            && (forgive_events[*f_idx].0 < cutoff
                || (forgive_events[*f_idx].0 == cutoff
                    && (!skip_rem_on_cutoff || !forgive_events[*f_idx].5)))
        {
            let (fd, ch_idx, fp, fi, ff, f_rem) = forgive_events[*f_idx];
            *f_idx += 1;
            advance_mob_to(mob_open_billed_prin, mob_sm_pair, bal_mod_reopens_mob, sched, 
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
                *a_idx,
            )?;
            apply_mob_int_adjs_up_to(mob_open_billed_prin, fd, a_idx, prin, unpaid_int, mod_hist)?;
            if f_rem {
                if !*paid_early && *prin > 0 && fd > *last_assessed {
                    let has_upcoming = *next_bi < bd_list.len()
                        && fd < bd_list[*next_bi].1
                        && !sched.mob_forced_by_days.contains(&b_list[*next_bi].bill_no);
                    let wps = wps_for_bill(mob_sm_pair, sched, *last_assessed, fd, *next_bi, b_list, bd_list, pa_list);
                    let stub = compute_mob_partial_stub(mob_sm_pair, sched, 
                        *last_assessed,
                        fd,
                        mob_basis(*mob_open_billed_prin, *prin, *next_bi, bd_list.len()),
                        mod_hist,
                        has_upcoming.then(|| mob_period_ppy_at(sched, *next_bi)),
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
                let rem_fees = waive_all_open_fees(df_list, b_list, bd_list, fd)?;
                // #369: What is given up is what was owed: an interest credit that is still open has already lowered it.
                // #381 Point 19: unused days of a month charged ahead also lower what is owed on a charge-off day.
                let credit = if input.credit_unused_days_on_payoff.is_on() && fd < *last_assessed {
                    unused_days_credit(mob_sm_pair, sched, fd, mob_early_assessed, mod_hist)?
                } else {
                    0
                };
                let forg_now = checked_add_i64(
                    checked_sub_i64(
                        checked_add_i64(
                            checked_add_i64(*prin, *sa_cents, "totalForgivenCents")?,
                            *unpaid_int,
                            "totalForgivenCents",
                        )?,
                        credit,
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
                *mob_open_billed_prin = 0;
                *paid_early = true;
                mob_early_assessed.clear();
                *unused_credit = 0;
                if closed.is_none() {
                    *closed = Some(fd);
                }
            } else {
                let df_p = fp.min(*prin);
                let before_p = *prin;
                let old_ob = *mob_open_billed_prin;
                *prin -= df_p;
                let new_ob = old_ob.min(*prin);
                *mob_open_billed_prin = new_ob;
                push_mob_basis_delta(
                    mod_hist, fd, before_p, *prin, old_ob, new_ob,
                    mob_extra_by_days_default, Some(*last_assessed), 0,
                );
                let df_i = fi;
                *unpaid_int = checked_sub_i64(*unpaid_int, df_i, "mobUnpaidInterestCents")?;
                sched.io_take_off(fd, df_i, true, b_list, bd_list);
                let actual_ff = consume_dated_fees_up_to(df_list, fd, ff);
                *total_forg = checked_add_i64(*total_forg, df_p + df_i + actual_ff, "totalForgivenCents")?;
            }
        }
        Ok(())
    };

    // Chronological ADD_TO_PRINCIPAL & SET_ASIDE helper for MOB (#96)
    let apply_mob_cap_and_set_aside_up_to = |mob_open_billed_prin: &mut i64, mob_sm_pair: [u8; 2], bal_mod_reopens_mob: &mut Vec<(Ymd, i64)>, sched: &mut ScheduleState<'_, '_>, cutoff: Ymd,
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
                    advance_mob_to(mob_open_billed_prin, mob_sm_pair, bal_mod_reopens_mob, sched, 
                        cd, prin, unpaid_int, at_end_int, at_end_rel, next_bi, last_assessed,
                        m_idx, mod_hist, paid_early, b_list, bd_list, pa_list, io_flags, lines, *a_idx,
                    )?;
                    apply_mob_int_adjs_up_to(mob_open_billed_prin, cd, a_idx, prin, unpaid_int, mod_hist)?;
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
                            added_p = checked_add_i64(added_p, cap_i, "mobCapInterest")?;
                            // Issue #114: Lower past-due bills' remaining interest FIFO (matches AMORTIZED).
                            let taken_cap = reduce_past_due_bill_interest_fifo(
                                b_list,
                                bd_list,
                                cd,
                                cap_i,
                                true,
                                None,
                                &mut sched.io_taken_off,
                            );
                            sched.io_take_off(cd, cap_i - taken_cap, false, b_list, bd_list);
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
                        added_p = checked_add_i64(added_p, take_f, "mobCapFees")?;
                    }
                    if added_p > 0 {
                        let before_p = *prin;
                        let old_ob = *mob_open_billed_prin;
                        *prin = checked_add_i64(*prin, added_p, "mobPrincipalCents")?;
                        *tot_cap_prin = checked_add_i64(*tot_cap_prin, added_p, "totalCapitalizedPrincipal")?;
                        // Issue #114: ADD_TO_PRINCIPAL always takes effect on its exact effective date.
                        push_mob_basis_delta(mod_hist, cd, before_p, *prin, old_ob, old_ob, true, None, 0);
                    }
                }
                (_, Some(sd)) => {
                    let ev = set_aside_events[*s_idx].clone();
                    *s_idx += 1;
                    advance_mob_to(mob_open_billed_prin, mob_sm_pair, bal_mod_reopens_mob, sched, 
                        sd, prin, unpaid_int, at_end_int, at_end_rel, next_bi, last_assessed,
                        m_idx, mod_hist, paid_early, b_list, bd_list, pa_list, io_flags, lines, *a_idx,
                    )?;
                    apply_mob_int_adjs_up_to(mob_open_billed_prin, sd, a_idx, prin, unpaid_int, mod_hist)?;
                    let sa_p = ev.principal_cents.min(*prin);
                    if sa_p > 0 {
                        let before_p = *prin;
                        let old_ob = *mob_open_billed_prin;
                        *prin -= sa_p;
                        let new_ob = old_ob.min(*prin);
                        *mob_open_billed_prin = new_ob;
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
                            Some((onboarding_unpaid_count, sched.io_end)),
                            &mut sched.io_taken_off,
                        );
                        sched.io_take_off(sd, sa_i - taken_sa, false, b_list, bd_list);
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
    let mut mob_lc_idx = 0usize;
    let mut mob_rf_lc_idx = 0usize;

    // #157: Non-mutating credit-closure check for MONTHLY_ON_BALANCE.
    #[allow(clippy::too_many_arguments)]
    let try_close_mob_by_credit_on = |mob_open_billed_prin: &mut i64, mob_sm_pair: [u8; 2], bal_mod_reopens_mob: &mut Vec<(Ymd, i64)>, sched: &mut ScheduleState<'_, '_>, cd: Ymd,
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
        let saved_smi = sched.skipped_month_int.clone();
        let saved_ob_tmp = *mob_open_billed_prin;
        advance_mob_to(mob_open_billed_prin, mob_sm_pair, bal_mod_reopens_mob, sched, 
            cd, &mut p_tmp, &mut ui_tmp, &mut ae_tmp, &mut aer_tmp, &mut nbi_tmp,
            &mut la_tmp, &mut bm_tmp, &mut mh_tmp, &mut pe_tmp, &mut b_tmp,
            bd_list, pa_list, io_flags, &mut lines_tmp, ia_tmp,
        )?;
        sched.skipped_month_int = saved_smi;
        let adj_res = apply_mob_int_adjs_up_to(mob_open_billed_prin, cd, &mut ia_tmp, &mut p_tmp, &mut ui_tmp, &mut mh_tmp);
        if let Err(e) = adj_res {
            *mob_open_billed_prin = saved_ob_tmp;
            return Err(e);
        }
        let stub_preview = if !pe_tmp && p_tmp > 0 && cd > la_tmp {
            let has_up = nbi_tmp < bd_list.len()
                && cd < bd_list[nbi_tmp].1
                && !sched.mob_forced_by_days.contains(&b_list[nbi_tmp].bill_no);
            let wps = wps_for_bill(mob_sm_pair, sched, la_tmp, cd, nbi_tmp, &b_tmp, bd_list, pa_list);
            compute_mob_partial_stub(mob_sm_pair, sched, la_tmp, cd, mob_basis(*mob_open_billed_prin, p_tmp, nbi_tmp, bd_list.len()), &mh_tmp, has_up.then(|| mob_period_ppy_at(sched, nbi_tmp)), wps, None, "")
        } else {
            Ok(0)
        };
        *mob_open_billed_prin = saved_ob_tmp;
        let stub_preview = stub_preview?;
        let net_total_tmp = (p_tmp as i128)
            + (*sa_cents as i128)
            + (ui_tmp as i128)
            + (ae_tmp as i128)
            + (stub_preview as i128);
        if net_total_tmp > 0 {
            return Ok(false);
        }
        advance_mob_to(mob_open_billed_prin, mob_sm_pair, bal_mod_reopens_mob, sched, 
            cd, prin, unpaid_int, at_end_int, at_end_rel, next_bi, last_assessed,
            m_idx, mod_hist, paid_early, b_list, bd_list, pa_list, io_flags, lines, *a_idx,
        )?;
        apply_mob_int_adjs_up_to(mob_open_billed_prin, cd, a_idx, prin, unpaid_int, mod_hist)?;
        if !*paid_early && *prin > 0 && cd > *last_assessed {
            let has_up = *next_bi < bd_list.len()
                && cd < bd_list[*next_bi].1
                && !sched.mob_forced_by_days.contains(&b_list[*next_bi].bill_no);
            let wps = wps_for_bill(mob_sm_pair, sched, *last_assessed, cd, *next_bi, b_list, bd_list, pa_list);
            let stub = compute_mob_partial_stub(mob_sm_pair, sched, 
                *last_assessed, cd, mob_basis(*mob_open_billed_prin, *prin, *next_bi, bd_list.len()), mod_hist, has_up.then(|| mob_period_ppy_at(sched, *next_bi)), wps, Some(lines),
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
        *mob_open_billed_prin = 0;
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
    let apply_mob_principal_spilling_int_adjs_on = |mob_open_billed_prin: &mut i64, mob_sm_pair: [u8; 2], bal_mod_reopens_mob: &mut Vec<(Ymd, i64)>, sched: &mut ScheduleState<'_, '_>, d: Ymd,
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
        let saved_smi = sched.skipped_month_int.clone();
        let saved_ob_tmp = *mob_open_billed_prin;
        advance_mob_to(mob_open_billed_prin, mob_sm_pair, bal_mod_reopens_mob, sched, 
            d, &mut p_tmp, &mut ui_tmp, &mut ae_tmp, &mut aer_tmp, &mut nbi_tmp,
            &mut la_tmp, &mut bm_tmp, &mut mh_tmp, &mut pe_tmp, &mut b_tmp,
            bd_list, pa_list, io_flags, &mut lines_tmp, ia_tmp,
        )?;
        sched.skipped_month_int = saved_smi;
        let before_probe_p = p_tmp;
        apply_mob_int_adjs_up_to(mob_open_billed_prin, d, &mut ia_tmp, &mut p_tmp, &mut ui_tmp, &mut mh_tmp)?;
        *mob_open_billed_prin = saved_ob_tmp;
        if p_tmp >= before_probe_p {
            return Ok(());
        }
        advance_mob_to(mob_open_billed_prin, mob_sm_pair, bal_mod_reopens_mob, sched, 
            d, prin, unpaid_int, at_end_int, at_end_rel, next_bi, last_assessed,
            m_idx, mod_hist, paid_early, b_list, bd_list, pa_list, io_flags, lines, *a_idx,
        )?;
        apply_mob_int_adjs_up_to(mob_open_billed_prin, d, a_idx, prin, unpaid_int, mod_hist)?;
        Ok(())
    };

    // Single-source-of-truth MOB lifecycle day step (shared by pre- and post-deposit loops).
    let run_mob_lifecycle_day = |d: Ymd, mut sched: &mut ScheduleState<'_, '_>, mut bal_mod_reopens_mob: &mut Vec<(Ymd, i64)>, mob_early_assessed: &mut Vec<MobEarlyAssessedEntry>, __ref_mob_open_billed_prin: &mut i64, __ref_mob_sm_pair: &mut [u8; 2], __ref_mob_forgive_idx: &mut usize, __ref_mob_int_adj_idx: &mut usize, __ref_mob_cap_idx: &mut usize, __ref_mob_sa_idx: &mut usize, __ref_re_age_idx: &mut usize, __ref_modify_idx: &mut usize, __ref_frequency_idx: &mut usize, __ref_live_recalc_idx: &mut usize, __ref_live_recalc_occurred: &mut bool, __ref_dsi_principal: &mut i64, __ref_dsi_unpaid_interest: &mut i64, __ref_mob_at_end_deferred_int: &mut i64, __ref_mob_at_end_released: &mut bool, __ref_mob_next_bill_idx: &mut usize, __ref_mob_last_assessed_date: &mut Ymd, __ref_dsi_bal_mod_idx: &mut usize, mut mob_bal_mod_history: &mut Vec<(Ymd, i64, bool)>, __ref_mob_paid_off_early: &mut bool, __ref_set_aside_cents: &mut i64, __ref_total_capitalized_principal_cents: &mut i64, __ref_total_set_aside_from_principal_cents: &mut i64, __ref_total_set_aside_from_interest_cents: &mut i64, __ref_total_forgiven_cents: &mut i64, __ref_written_off_small_balance_cents: &mut i64, __ref_total_overpayment_cents: &mut i64, __ref_unused_interest_credit_cents: &mut i64, __ref_paid_off_date: &mut Option<Ymd>, __ref_active_regular_pmt: &mut i64, __ref_active_sm_pair: &mut [u8; 2], __ref_post_last_bill_anchor: &mut u8, mut bills: &mut Vec<ServicingBill>, mut bill_dates: &mut Vec<(Ymd, Ymd)>, mut deferred_carried_after: &mut Vec<i64>, mut next_bill_carried_after: &mut Vec<i64>, mut at_end_carried_after: &mut Vec<i64>, mut period_anchor_days: &mut Vec<u8>, mut is_io_bill: &mut Vec<bool>, mut dated_fees: &mut Vec<DatedFeeState>, mut accrual_lines: &mut Vec<AccrualStretchLine>, mut deposit_traces: &mut Vec<DepositAllocationTrace>, mut modifications_records: &mut Vec<ServicingModificationRecord>, mut warnings: &mut Vec<ServicingWarning>| -> Result<(), String> {
        let mut mob_open_billed_prin = *__ref_mob_open_billed_prin;
        let mut mob_sm_pair = *__ref_mob_sm_pair;
        let mut mob_forgive_idx = *__ref_mob_forgive_idx;
        let mut mob_int_adj_idx = *__ref_mob_int_adj_idx;
        let mut mob_cap_idx = *__ref_mob_cap_idx;
        let mut mob_sa_idx = *__ref_mob_sa_idx;
        let mut re_age_idx = *__ref_re_age_idx;
        let mut modify_idx = *__ref_modify_idx;
        let mut frequency_idx = *__ref_frequency_idx;
        let mut live_recalc_idx = *__ref_live_recalc_idx;
        let mut live_recalc_occurred = *__ref_live_recalc_occurred;
        let mut dsi_principal = *__ref_dsi_principal;
        let mut dsi_unpaid_interest = *__ref_dsi_unpaid_interest;
        let mut mob_at_end_deferred_int = *__ref_mob_at_end_deferred_int;
        let mut mob_at_end_released = *__ref_mob_at_end_released;
        let mut mob_next_bill_idx = *__ref_mob_next_bill_idx;
        let mut mob_last_assessed_date = *__ref_mob_last_assessed_date;
        let mut dsi_bal_mod_idx = *__ref_dsi_bal_mod_idx;
        let mut mob_paid_off_early = *__ref_mob_paid_off_early;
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
            apply_mob_forgiveness_up_to(&mut mob_open_billed_prin, mob_sm_pair, bal_mod_reopens_mob, sched, 
                d, false, &mut mob_forgive_idx, &mut mob_int_adj_idx, &mut dsi_principal,
                &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int, &mut mob_at_end_released,
                &mut set_aside_cents, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                &mut dsi_bal_mod_idx, mob_bal_mod_history, &mut total_forgiven_cents, &mut written_off_small_balance_cents,
                &mut paid_off_date, &mut mob_paid_off_early, dated_fees, bills,
                bill_dates, period_anchor_days, is_io_bill, accrual_lines,
                mob_early_assessed, &mut unused_interest_credit_cents,
            )?;
            apply_mob_cap_and_set_aside_up_to(&mut mob_open_billed_prin, mob_sm_pair, bal_mod_reopens_mob, sched, 
                d, false, &mut mob_cap_idx, &mut mob_sa_idx, &mut mob_int_adj_idx, &mut dsi_principal,
                &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int, &mut mob_at_end_released,
                &mut set_aside_cents, &mut total_capitalized_principal_cents,
                &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents,
                &mut mob_next_bill_idx, &mut mob_last_assessed_date, &mut dsi_bal_mod_idx,
                mob_bal_mod_history, &mut mob_paid_off_early, dated_fees, bills,
                bill_dates, period_anchor_days, is_io_bill, accrual_lines,
            )?;
            // #361 (hoisted bills_before preserves #285): In DUE_DATE mode, up to the agreement a missed bill costs nothing extra.
            // From that day on it is no late bill any more: its principal bears interest again, as on `AMORTIZED` (#280).
            let bills_before = bills.len();
            while mob_due_date_mode && re_age_idx < re_age_events.len() && re_age_events[re_age_idx].0 <= d {
                let re_eff = re_age_events[re_age_idx].0;
                advance_mob_to(&mut mob_open_billed_prin, mob_sm_pair, bal_mod_reopens_mob, sched,
                    re_eff, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                    &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                    &mut dsi_bal_mod_idx, mob_bal_mod_history, &mut mob_paid_off_early,
                    bills, bill_dates, period_anchor_days, is_io_bill, accrual_lines, mob_int_adj_idx,
                )?;
                apply_mob_int_adjs_up_to(&mut mob_open_billed_prin, re_eff, &mut mob_int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest, mob_bal_mod_history)?;
                sched.apply_re_age_up_to(
                    re_eff, &mut re_age_idx, bills, bill_dates, deferred_carried_after,
                    next_bill_carried_after, at_end_carried_after,
                    period_anchor_days, is_io_bill, warnings, post_last_bill_anchor, active_sm_pair,
                )?;
                release_mob_open_billed(re_eff, &mut mob_open_billed_prin, dsi_principal, mob_next_bill_idx, bills, bill_dates, mob_bal_mod_history);
            }
            sched.apply_re_age_up_to(
                d, &mut re_age_idx, bills, bill_dates, deferred_carried_after,
                next_bill_carried_after, at_end_carried_after,
                period_anchor_days, is_io_bill, warnings, post_last_bill_anchor, active_sm_pair,
            )?;
            // Days after the old last due date that a payment was charged for already are not charged again on the first bill added (#285).
            if bills_before > 0 && bills.len() > bills_before && mob_last_assessed_date > bill_dates[bills_before - 1].1 {
                sched.mob_forced_by_days.insert(bills[bills_before].bill_no);
            }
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
                advance_mob_to(&mut mob_open_billed_prin, mob_sm_pair, bal_mod_reopens_mob, sched, 
                    d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                    &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                    &mut dsi_bal_mod_idx, mob_bal_mod_history, &mut mob_paid_off_early,
                    bills, bill_dates, period_anchor_days, is_io_bill, accrual_lines, mob_int_adj_idx,
                )?;
                apply_mob_int_adjs_up_to(&mut mob_open_billed_prin, d, &mut mob_int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest, mob_bal_mod_history)?;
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
                sched.principal_moves = mob_bal_mod_history
                    .iter()
                    .filter(|m| m.2)
                    .map(|m| (m.0, m.1))
                    .collect();
                sched.apply_live_recalc_up_to(
                    d, false, &mut live_recalc_idx, &mut live_recalc_occurred, &mut active_regular_pmt,
                    use_ctx, bills, bill_dates, deferred_carried_after,
                    next_bill_carried_after, at_end_carried_after,
                    period_anchor_days, is_io_bill,
                )?;
            } else {
                sched.principal_moves = mob_bal_mod_history
                    .iter()
                    .filter(|m| m.2)
                    .map(|m| (m.0, m.1))
                    .collect();
                sched.apply_live_recalc_up_to(
                    d, false, &mut live_recalc_idx, &mut live_recalc_occurred, &mut active_regular_pmt,
                    mob_pre_ctx, bills, bill_dates, deferred_carried_after,
                    next_bill_carried_after, at_end_carried_after,
                    period_anchor_days, is_io_bill,
                )?;
            }
            while modify_idx < modify_events.len()
                && modify_events[modify_idx].eff <= d
                && mob_paid_off_early
            {
                sched.modify_settled[modify_idx] = true;
                modify_idx += 1;
            }
            if modify_idx < modify_events.len() && modify_events[modify_idx].eff <= d {
                advance_mob_to(&mut mob_open_billed_prin, mob_sm_pair, bal_mod_reopens_mob, sched, 
                    d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                    &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                    &mut dsi_bal_mod_idx, mob_bal_mod_history, &mut mob_paid_off_early,
                    bills, bill_dates, period_anchor_days, is_io_bill, accrual_lines, mob_int_adj_idx,
                )?;
                apply_mob_int_adjs_up_to(&mut mob_open_billed_prin, d, &mut mob_int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest, mob_bal_mod_history)?;
                if !sched.modify_settled[modify_idx] && d > mob_last_assessed_date && dsi_principal > 0 {
                    let wps = wps_for_bill(mob_sm_pair, sched, mob_last_assessed_date, d, mob_next_bill_idx, bills, bill_dates, period_anchor_days);
                    let pre_stub = compute_mob_partial_stub(mob_sm_pair, sched, 
                        mob_last_assessed_date,
                        d,
                        mob_basis(mob_open_billed_prin, dsi_principal, mob_next_bill_idx, bill_dates.len()),
                        mob_bal_mod_history,
                        None,
                        wps,
                        Some(&mut accrual_lines),
                        "Monthly-on-balance pre-modify stub",
                    )?;
                    dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, pre_stub, "mobPreModifyStub")?;
                    mob_last_assessed_date = d;
                }
                sched.interest_charged_to = mob_last_assessed_date;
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
                    if moved_p > 0 {
                        dsi_principal = (dsi_principal - moved_p).max(0);
                        mob_bal_mod_history.push((agreed, -moved_p, false));
                    }
                }
                if sched.apply_modify_up_to(
                    d, false, &mut modify_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                    Some(&mut mob_at_end_deferred_int), None,
                    &mut set_aside_cents, &mut total_forgiven_cents, &mut total_capitalized_principal_cents,
                    &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents,
                    &mut active_regular_pmt, bills, bill_dates, deferred_carried_after,
                    next_bill_carried_after, at_end_carried_after,
                    period_anchor_days, is_io_bill, modifications_records,
                    &mut post_last_bill_anchor, &mut active_sm_pair,
                )? {
                    sched.sm_pair = active_sm_pair;
                    mob_last_assessed_date = mob_last_assessed_date.max(d);
                    let running_idx = bill_dates.iter().take_while(|&&(_, bd)| bd <= mob_last_assessed_date).count();
                    // #190: Until a refund the old due dates were used; mark the running bill BY_DAYS.
                    if mob_last_assessed_date > d && (running_idx == 0 || bill_dates[running_idx - 1].1 != mob_last_assessed_date) {
                        if let Some(running) = bills.get(running_idx) {
                            sched.mob_forced_by_days.insert(running.bill_no);
                        }
                    }
                    mob_next_bill_idx = if mob_due_date_mode {
                        bill_dates.iter().take_while(|&&(_, bd)| bd <= d).count()
                    } else {
                        running_idx
                    };
                    mob_sm_pair = active_sm_pair;
                    if mob_due_date_mode {
                        let new_ob = bills
                            .iter()
                            .zip(bill_dates.iter())
                            .filter(|(b, &(_, bd))| bd <= d && b.remaining_due_cents > 0)
                            .map(|(b, _)| (b.scheduled_principal_cents - b.paid_principal_cents).max(0))
                            .fold(0i64, i64::saturating_add)
                            .min(dsi_principal);
                        mob_open_billed_prin = new_ob;
                    }
                }
            }
            while frequency_idx < frequency_events.len()
                && frequency_events[frequency_idx].eff <= d
                && mob_paid_off_early
            {
                frequency_idx += 1;
            }
            if frequency_idx < frequency_events.len() && frequency_events[frequency_idx].eff <= d {
                advance_mob_to(&mut mob_open_billed_prin, mob_sm_pair, bal_mod_reopens_mob, sched, 
                    d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                    &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                    &mut dsi_bal_mod_idx, mob_bal_mod_history, &mut mob_paid_off_early,
                    bills, bill_dates, period_anchor_days, is_io_bill, accrual_lines, mob_int_adj_idx,
                )?;
                apply_mob_int_adjs_up_to(&mut mob_open_billed_prin, d, &mut mob_int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest, mob_bal_mod_history)?;
                sched.interest_charged_to = mob_last_assessed_date;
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
                        mob_bal_mod_history.push((agreed, -moved_p, false));
                    }
                }
                if sched.apply_frequency_up_to(
                    d, false, &mut frequency_idx, dsi_principal, &mut dsi_unpaid_interest, None, set_aside_cents,
                    None,
                    &mut active_regular_pmt, bills, bill_dates, deferred_carried_after,
                    next_bill_carried_after, at_end_carried_after,
                    period_anchor_days, is_io_bill,
                    &mut post_last_bill_anchor, &mut active_sm_pair,
                )? {
                    sched.sm_pair = active_sm_pair;
                    // Issue #170: keep `mob_last_assessed_date` at prior period start so pre-switch days are never lost.
                    // Issue #185: skip past any already-charged due date so the month is never charged twice.
                    // Issue #192: if pre-switch days sat inside a superseded `WAIVED` month, advance to `d`.
                    if sched.waived_skip_intervals
                        .iter()
                        .any(|&(a, b)| a <= mob_last_assessed_date && b >= d)
                    {
                        mob_last_assessed_date = mob_last_assessed_date.max(d);
                        sched.interest_charged_to = mob_last_assessed_date;
                    }
                    let running_idx = bill_dates.iter().take_while(|&&(_, bd)| bd <= mob_last_assessed_date.max(d)).count();
                    // #190: Until a refund the old due dates were used; mark the running bill BY_DAYS.
                    if mob_last_assessed_date > d && (running_idx == 0 || bill_dates[running_idx - 1].1 != mob_last_assessed_date) {
                        if let Some(running) = bills.get(running_idx) {
                            sched.mob_forced_by_days.insert(running.bill_no);
                        }
                    }
                    mob_next_bill_idx = if mob_due_date_mode {
                        bill_dates.iter().take_while(|&&(_, bd)| bd <= d).count()
                    } else {
                        running_idx
                    };
                    mob_sm_pair = active_sm_pair;
                }
            }
            let closed_by_cr = try_close_mob_by_credit_on(&mut mob_open_billed_prin, mob_sm_pair, bal_mod_reopens_mob, sched, 
                d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                &mut mob_at_end_released, &mut set_aside_cents, &mut mob_next_bill_idx,
                &mut mob_last_assessed_date, &mut dsi_bal_mod_idx, &mut mob_int_adj_idx,
                mob_bal_mod_history, &mut mob_paid_off_early, &mut unused_interest_credit_cents,
                &mut paid_off_date, bills, bill_dates, period_anchor_days, is_io_bill,
                dated_fees, accrual_lines, warnings,
            )?;
            if !closed_by_cr {
                apply_mob_principal_spilling_int_adjs_on(&mut mob_open_billed_prin, mob_sm_pair, bal_mod_reopens_mob, sched, 
                    d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                    &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                    &mut dsi_bal_mod_idx, &mut mob_int_adj_idx, mob_bal_mod_history,
                    &mut mob_paid_off_early, &paid_off_date, bills, bill_dates,
                    period_anchor_days, is_io_bill, accrual_lines,
                )?;
            }
            Ok(())
        })();
        *__ref_mob_open_billed_prin = mob_open_billed_prin;
        *__ref_mob_sm_pair = mob_sm_pair;
        *__ref_mob_forgive_idx = mob_forgive_idx;
        *__ref_mob_int_adj_idx = mob_int_adj_idx;
        *__ref_mob_cap_idx = mob_cap_idx;
        *__ref_mob_sa_idx = mob_sa_idx;
        *__ref_re_age_idx = re_age_idx;
        *__ref_modify_idx = modify_idx;
        *__ref_frequency_idx = frequency_idx;
        *__ref_live_recalc_idx = live_recalc_idx;
        *__ref_live_recalc_occurred = live_recalc_occurred;
        *__ref_dsi_principal = dsi_principal;
        *__ref_dsi_unpaid_interest = dsi_unpaid_interest;
        *__ref_mob_at_end_deferred_int = mob_at_end_deferred_int;
        *__ref_mob_at_end_released = mob_at_end_released;
        *__ref_mob_next_bill_idx = mob_next_bill_idx;
        *__ref_mob_last_assessed_date = mob_last_assessed_date;
        *__ref_dsi_bal_mod_idx = dsi_bal_mod_idx;
        *__ref_mob_paid_off_early = mob_paid_off_early;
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
    macro_rules! reopen_bills_after_advance {
        () => {
            for (md, amt) in bal_mod_reopens_mob.drain(..) {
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
                        active_sm_pair, mob_period_by_days, &mut bills, &bill_dates,
                        &mut deposit_traces, &mut bill_reopen_due_floor, rate_timeline,
                    )?;
                }
            }
        };
    }
    macro_rules! reopen_by_advance_up_to {
        ($to:expr) => {
            while paid_off_date.is_some()
                && bal_mods_as_of_snapshot
                    .get(dsi_bal_mod_idx)
                    .is_some_and(|&(md, _)| md <= $to)
            {
                advance_mob_to(
                    &mut mob_open_billed_prin,
                    mob_sm_pair,
                    &mut bal_mod_reopens_mob,
                    sched,
                    bal_mods_as_of_snapshot[dsi_bal_mod_idx].0,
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
                    mob_int_adj_idx,
                )?;
                reopen_bills_after_advance!();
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
            sched.mark_later_skip_months(ref_d, &bills, &bill_dates);
            while mob_rf_lc_idx < mob_lifecycle_dates.len() && mob_lifecycle_dates[mob_rf_lc_idx] < ref_d {
                let d = mob_lifecycle_dates[mob_rf_lc_idx];
                mob_rf_lc_idx += 1;
                advance_mob_to(&mut mob_open_billed_prin, mob_sm_pair, &mut bal_mod_reopens_mob, sched, 
                    d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                    &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                    &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early,
                    &mut bills, &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines, mob_int_adj_idx,
                )?;
                apply_mob_int_adjs_up_to(&mut mob_open_billed_prin, d, &mut mob_int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_bal_mod_history)?;
                while mob_forgive_idx < forgive_events.len()
                    && forgive_events[mob_forgive_idx].0 <= d
                    && !forgive_events[mob_forgive_idx].5
                {
                    let fd = forgive_events[mob_forgive_idx].0;
                    apply_mob_forgiveness_up_to(&mut mob_open_billed_prin, mob_sm_pair, &mut bal_mod_reopens_mob, sched, 
                        fd, true, &mut mob_forgive_idx, &mut mob_int_adj_idx, &mut dsi_principal,
                        &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int, &mut mob_at_end_released,
                        &mut set_aside_cents, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                        &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut total_forgiven_cents, &mut written_off_small_balance_cents,
                        &mut paid_off_date, &mut mob_paid_off_early, &mut dated_fees, &mut bills,
                        &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                        &mut mob_early_assessed, &mut unused_interest_credit_cents,
                    )?;
                }
                while mob_forgive_idx < forgive_events.len()
                    && forgive_events[mob_forgive_idx].0 <= d
                    && setup.small_balance_wo_change_idx == Some(forgive_events[mob_forgive_idx].1)
                {
                    let fd = forgive_events[mob_forgive_idx].0;
                    apply_mob_forgiveness_up_to(&mut mob_open_billed_prin, mob_sm_pair, &mut bal_mod_reopens_mob, sched, 
                        fd, false, &mut mob_forgive_idx, &mut mob_int_adj_idx, &mut dsi_principal,
                        &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int, &mut mob_at_end_released,
                        &mut set_aside_cents, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                        &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut total_forgiven_cents, &mut written_off_small_balance_cents,
                        &mut paid_off_date, &mut mob_paid_off_early, &mut dated_fees, &mut bills,
                        &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                        &mut mob_early_assessed, &mut unused_interest_credit_cents,
                    )?;
                }
                apply_mob_cap_and_set_aside_up_to(&mut mob_open_billed_prin, mob_sm_pair, &mut bal_mod_reopens_mob, sched, 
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
                    advance_mob_to(&mut mob_open_billed_prin, mob_sm_pair, &mut bal_mod_reopens_mob, sched, 
                        d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                        &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                        &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early,
                        &mut bills, &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines, mob_int_adj_idx,
                    )?;
                    apply_mob_int_adjs_up_to(&mut mob_open_billed_prin, d, &mut mob_int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_bal_mod_history)?;
                    // #190: Charge pre-modify stub before settling Phase A ahead of a refund, and mark the open bill BY_DAYS.
                    if !sched.modify_settled[mi] && d > mob_last_assessed_date && dsi_principal > 0 {
                        let wps = wps_for_bill(mob_sm_pair, sched, mob_last_assessed_date, d, mob_next_bill_idx, &bills, &bill_dates, &period_anchor_days);
                        let pre_stub = compute_mob_partial_stub(mob_sm_pair, sched, 
                            mob_last_assessed_date,
                            d,
                            mob_basis(mob_open_billed_prin, dsi_principal, mob_next_bill_idx, bill_dates.len()),
                            &mob_bal_mod_history,
                            None,
                            wps,
                            Some(&mut accrual_lines),
                            "Monthly-on-balance pre-modify stub",
                        )?;
                        dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, pre_stub, "mobPreModifyStub")?;
                        mob_last_assessed_date = d;
                        if let Some(open) = bills.get(mob_next_bill_idx) {
                            sched.mob_forced_by_days.insert(open.bill_no);
                        }
                    }
                    sched.settle_modify_phase_a(
                        mi, &mut dsi_principal, &mut dsi_unpaid_interest,
                        Some(&mut mob_at_end_deferred_int), &mut set_aside_cents,
                        &mut total_forgiven_cents, &mut total_capitalized_principal_cents,
                        &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents,
                    )?;
                }
            }
            advance_mob_to(&mut mob_open_billed_prin, mob_sm_pair, &mut bal_mod_reopens_mob, sched, 
                ref_d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early,
                &mut bills, &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines, mob_int_adj_idx,
            )?;
            reopen_bills_after_advance!();
            let was_paid_off = mob_paid_off_early
                || (dsi_principal == 0 && set_aside_cents == 0 && dsi_unpaid_interest <= 0);
            // Refunds of one payoff that follow one another are one refund: the bills carry all of it (#279).
            let due_unpaid = bills.iter().zip(bill_dates.iter()).any(|(b, &(_, d))| d <= ref_d && b.remaining_due_cents > 0);
            let goes_on = refund_chain.filter(|chain| {
                !was_paid_off
                    && !due_unpaid
                    && chain.changes_seen == dsi_bal_mod_idx
                    && !mob_lifecycle_dates.iter().any(|&d| chain.last_refund <= d && d < ref_d)
                    && bill_dates.last().is_some_and(|&(_, d)| d > ref_d)
            });
            let nsc_rf = sched.non_slice_credits_for(&bills);
            sync_bill_payment_slices_to_totals(&mut bills, &mut deposit_traces, &nsc_rf);
            let charged_early: Vec<(usize, Ymd, i64)> =
                mob_early_assessed.iter().map(|e| (e.0, e.10.paid_on, e.10.interest)).collect();
            split_bill_lines_like_payments(&mut bills, &mut deposit_traces, Some(input), &charged_early);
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
            let ahead_before: i64 = mob_early_assessed.iter().map(|e| e.10.interest).fold(0i64, i64::saturating_add);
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
                    mob_paid_off_early = false;
                    unused_interest_credit_cents = 0;
                    while mob_next_bill_idx < bill_dates.len() && bill_dates[mob_next_bill_idx].1 <= ref_d {
                        mob_last_assessed_date = bill_dates[mob_next_bill_idx].1;
                        mob_next_bill_idx += 1;
                    }
                    // Keep the period's own start date: `mob_bal_mod_history` splits by days so days before `ref_d` accrue $0 (#153).
                }
                let before_p = dsi_principal;
                let old_ob = mob_open_billed_prin;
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
                    mob_open_billed_prin = new_ob;
                    // Always split by days so zero interest is charged for days before `ref_d` (#147).
                    push_mob_basis_delta(
                        &mut mob_bal_mod_history, ref_d, before_p, dsi_principal, old_ob, new_ob, true, None, 0,
                    );
                }
                while let Some(&(ebi, prev_la, d_ui, d_ae, d_ob, ln_start, ln_end, c_i, s_i, f_i, _)) =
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
                        mob_open_billed_prin = mob_open_billed_prin.saturating_sub(d_ob).max(0);
                        if ln_end > ln_start && accrual_lines.len() >= ln_end {
                            accrual_lines.drain(ln_start..ln_end);
                        }
                    } else {
                        break;
                    }
                }
                sched.charged_ahead_on(
                    ref_d,
                    mob_early_assessed.iter().map(|e| e.10.interest).fold(0i64, i64::saturating_add).saturating_sub(ahead_before),
                );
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
                        active_sm_pair, mob_period_by_days, &mut bills, &bill_dates,
                        &mut deposit_traces, &mut bill_reopen_due_floor, rate_timeline,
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
        let ahead_before: i64 = mob_early_assessed.iter().map(|e| e.10.interest).fold(0i64, i64::saturating_add);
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
            reopen_by_advance_up_to!(d);
            run_mob_lifecycle_day(d, sched, &mut bal_mod_reopens_mob, &mut mob_early_assessed, &mut mob_open_billed_prin, &mut mob_sm_pair, &mut mob_forgive_idx, &mut mob_int_adj_idx, &mut mob_cap_idx, &mut mob_sa_idx, &mut re_age_idx, &mut modify_idx, &mut frequency_idx, &mut live_recalc_idx, &mut live_recalc_occurred, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int, &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date, &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early, &mut set_aside_cents, &mut total_capitalized_principal_cents, &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents, &mut total_forgiven_cents, &mut written_off_small_balance_cents, &mut total_overpayment_cents, &mut unused_interest_credit_cents, &mut paid_off_date, &mut active_regular_pmt, &mut active_sm_pair, &mut post_last_bill_anchor, &mut bills, &mut bill_dates, &mut deferred_carried_after, &mut next_bill_carried_after, &mut at_end_carried_after, &mut period_anchor_days, &mut is_io_bill, &mut dated_fees, &mut accrual_lines, &mut deposit_traces, &mut modifications_records, &mut warnings)?;
        }
        reopen_by_advance_up_to!(eff.add_days(-1));
        // Same-day partial FORGIVE (forgiveRemaining: false), ADD_TO_PRINCIPAL and SET_ASIDE come before today's payment (#134).
        apply_mob_forgiveness_up_to(&mut mob_open_billed_prin, mob_sm_pair, &mut bal_mod_reopens_mob, sched, 
            *eff, true, &mut mob_forgive_idx, &mut mob_int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
            &mut mob_at_end_deferred_int, &mut mob_at_end_released, &mut set_aside_cents,
            &mut mob_next_bill_idx, &mut mob_last_assessed_date, &mut dsi_bal_mod_idx,
            &mut mob_bal_mod_history, &mut total_forgiven_cents, &mut written_off_small_balance_cents, &mut paid_off_date,
            &mut mob_paid_off_early, &mut dated_fees, &mut bills, &bill_dates,
            &period_anchor_days, &is_io_bill, &mut accrual_lines,
            &mut mob_early_assessed, &mut unused_interest_credit_cents,
        )?;
        // Same-day ADD_TO_PRINCIPAL and SET_ASIDE come before today's payment too (#134).
        apply_mob_cap_and_set_aside_up_to(&mut mob_open_billed_prin, mob_sm_pair, &mut bal_mod_reopens_mob, sched, 
            *eff, false, &mut mob_cap_idx, &mut mob_sa_idx, &mut mob_int_adj_idx, &mut dsi_principal,
            &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int, &mut mob_at_end_released,
            &mut set_aside_cents, &mut total_capitalized_principal_cents,
            &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents,
            &mut mob_next_bill_idx, &mut mob_last_assessed_date, &mut dsi_bal_mod_idx,
            &mut mob_bal_mod_history, &mut mob_paid_off_early, &mut dated_fees, &mut bills,
            &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
        )?;
        // Issue #51: Chronological RE_AGE before this payment
        // #361 (hoisted bills_before preserves #285): In DUE_DATE mode, missed bills earn no extra interest before RE_AGE,
        // and bear interest again from RE_AGE onward.
        let bills_before = bills.len();
        while mob_due_date_mode && re_age_idx < re_age_events.len() && re_age_events[re_age_idx].0 <= *eff {
            let re_eff = re_age_events[re_age_idx].0;
            advance_mob_to(&mut mob_open_billed_prin, mob_sm_pair, &mut bal_mod_reopens_mob, sched,
                re_eff, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early,
                &mut bills, &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines, mob_int_adj_idx,
            )?;
            apply_mob_int_adjs_up_to(&mut mob_open_billed_prin, re_eff, &mut mob_int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_bal_mod_history)?;
            sched.apply_re_age_up_to(
                re_eff, &mut re_age_idx, &mut bills, &mut bill_dates, &mut deferred_carried_after,
                &mut next_bill_carried_after, &mut at_end_carried_after,
                &mut period_anchor_days, &mut is_io_bill, &mut warnings, post_last_bill_anchor, active_sm_pair,
            )?;
            release_mob_open_billed(re_eff, &mut mob_open_billed_prin, dsi_principal, mob_next_bill_idx, &bills, &bill_dates, &mut mob_bal_mod_history);
        }
        sched.apply_re_age_up_to(
            *eff, &mut re_age_idx, &mut bills, &mut bill_dates, &mut deferred_carried_after,
            &mut next_bill_carried_after, &mut at_end_carried_after,
            &mut period_anchor_days, &mut is_io_bill, &mut warnings, post_last_bill_anchor, active_sm_pair,
        )?;
        // Days after the old last due date that a payment was charged for already are not charged again on the first bill added (#285).
        if bills_before > 0 && bills.len() > bills_before && mob_last_assessed_date > bill_dates[bills_before - 1].1 {
            sched.mob_forced_by_days.insert(bills[bills_before].bill_no);
        }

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

        advance_mob_to(&mut mob_open_billed_prin, mob_sm_pair, &mut bal_mod_reopens_mob, sched, 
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
            mob_int_adj_idx,
        )?;
        apply_mob_int_adjs_up_to(&mut mob_open_billed_prin, 
            mob_eff,
            &mut mob_int_adj_idx,
            &mut dsi_principal,
            &mut dsi_unpaid_interest,
            &mut mob_bal_mod_history,
        )?;
        // #362: Today's payment goes to the bills as they are after today's `RE_AGE` (#280).
        if paid_off_date.is_none() && re_age_events.iter().any(|e| e.0 == mob_eff) {
            sched.principal_moves = mob_bal_mod_history.iter().filter(|m| m.2).map(|m| (m.0, m.1)).collect();
            sched.rebuild_before_payments(
                mob_eff, &mut live_recalc_idx, &mut live_recalc_occurred, &mut active_regular_pmt,
                LiveRecalcContext {
                    real_principal: dsi_principal,
                    interest_to: Some((mob_last_assessed_date, dsi_unpaid_interest, mob_at_end_deferred_int)),
                    bal_mods_applied: dsi_bal_mod_idx,
                    cur_set_aside: set_aside_cents,
                    future_unpaid_dated_fees: 0,
                    future_opening_int: 0,
                    future_int_credit: 0,
                    dsi_carry: None,
                },
                &mut bills, &bill_dates, &mut deferred_carried_after, &mut next_bill_carried_after,
                &mut at_end_carried_after, &period_anchor_days, &is_io_bill,
            )?;
        }
        // #319 Point 9: on a `MODIFY` day with `pastDueBills: KEEP`, settle the pre-modify stub
        // before same-day payments reduce the balance so paying an open bill on the MODIFY day
        // cannot alter the new plan's monthly payment. Not when the agreement drops this interest:
        // the payment pays the bills, and what it leaves open is given up (ADR 0011, #384).
        if modify_idx < modify_events.len()
            && modify_events[modify_idx].eff == mob_eff
            && modify_events[modify_idx].past_due_bills == ModifyPastDueBillsRule::Keep
            && modify_events[modify_idx].unpaid_interest != ModifyUnpaidInterestRule::Forgive
            && !sched.modify_settled[modify_idx]
            && mob_eff > mob_last_assessed_date
            && dsi_principal > 0
        {
            let wps = wps_for_bill(
                mob_sm_pair,
                sched,
                mob_last_assessed_date,
                mob_eff,
                mob_next_bill_idx,
                &bills,
                &bill_dates,
                &period_anchor_days,
            );
            let pre_stub = compute_mob_partial_stub(
                mob_sm_pair,
                sched,
                mob_last_assessed_date,
                mob_eff,
                mob_basis(mob_open_billed_prin, dsi_principal, mob_next_bill_idx, bill_dates.len()),
                &mob_bal_mod_history,
                None,
                wps,
                Some(&mut accrual_lines),
                "Monthly-on-balance pre-modify stub",
            )?;
            dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, pre_stub, "mobPreModifyStub")?;
            mob_last_assessed_date = mob_eff;
            // #360: The month that runs is charged up to today now. A payment that pays its bill early charges only the days that are left.
            if let Some(open) = bills.get(mob_next_bill_idx) {
                sched.mob_forced_by_days.insert(open.bill_no);
            }
        }
        let _ = try_close_mob_by_credit_on(&mut mob_open_billed_prin, mob_sm_pair, &mut bal_mod_reopens_mob, sched, 
            mob_eff, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
            &mut mob_at_end_released, &mut set_aside_cents, &mut mob_next_bill_idx,
            &mut mob_last_assessed_date, &mut dsi_bal_mod_idx, &mut mob_int_adj_idx,
            &mut mob_bal_mod_history, &mut mob_paid_off_early, &mut unused_interest_credit_cents,
            &mut paid_off_date, &mut bills, &bill_dates, &period_anchor_days, &is_io_bill,
            &dated_fees, &mut accrual_lines, &mut warnings,
        )?;
        reopen_bills_after_advance!();
        if paid_off_date.is_some()
            && (dsi_principal > 0
                || set_aside_cents > 0
                || dsi_unpaid_interest > 0
                || mob_at_end_deferred_int > 0
                || sum_unpaid_fees_at(mob_eff, &bills, &bill_dates, &dated_fees)? > 0)
        {
            paid_off_date = None;
        }

        let active_buckets: Vec<String> = if !dep.apply_to.is_empty() {
            dep.apply_to.clone()
        } else if input.allocation_strategy == AllocationStrategy::CustomOrder {
            default_waterfall.clone()
        } else {
            vec!["FEES".into(), "INTEREST".into(), "PRINCIPAL".into()]
        };
        let is_principal_only = active_buckets.len() == 1 && active_buckets[0] == "PRINCIPAL";
        if applied_now && net_cash > 0 && !is_principal_only {
            let _ = sched.unwind_same_day_fee_gaps(mob_eff, &mut bills);
        }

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
                && !sched.mob_forced_by_days.contains(&bills[mob_next_bill_idx].bill_no);
            let stub_preview = if mob_eff > mob_last_assessed_date {
                let wps = wps_for_bill(mob_sm_pair, sched, mob_last_assessed_date, mob_eff, mob_next_bill_idx, &bills, &bill_dates, &period_anchor_days);
                compute_mob_partial_stub(mob_sm_pair, sched, 
                    mob_last_assessed_date,
                    mob_eff,
                    mob_basis(mob_open_billed_prin, dsi_principal, mob_next_bill_idx, bill_dates.len()),
                    &mob_bal_mod_history,
                    has_upcoming_bill.then(|| mob_period_ppy_at(sched, mob_next_bill_idx)),
                    wps,
                    None,
                    "Monthly-on-balance partial-month payoff accrual",
                )?
            } else if input.credit_unused_days_on_payoff.is_on() && mob_eff < mob_last_assessed_date {
                // Issue #56 & #74: refund unused days already paid inside an early-payment window
                -unused_days_credit(mob_sm_pair, sched, mob_eff, &mob_early_assessed, &mob_bal_mod_history)?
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
            // Money set aside bears no interest, so the month ends once the rest of the balance is paid (#280).
            let clears_principal = cash_to_clear_principal(
                &active_buckets,
                fees_due_now,
                dsi_unpaid_interest,
                dsi_principal,
            );
            let mut settled_as_payoff_or_near_payoff = false;
            let mob_reb_eff = if pays_all
                && input.origination_fee_rebate_method != OriginationFeeRebateMethod::None
                && input.origination_fee_cents > 0
            {
                calc_origination_fee_rebate(input, start, bill_dates.iter().map(|&(_, d)| d), mob_eff)?
                    .min(full_payoff_needed)
            } else {
                0
            };
            if pays_all && net_cash >= full_payoff_needed - mob_reb_eff {
                if stub_preview > 0 {
                    let wps = wps_for_bill(mob_sm_pair, sched, mob_last_assessed_date, mob_eff, mob_next_bill_idx, &bills, &bill_dates, &period_anchor_days);
                    let stub = compute_mob_partial_stub(mob_sm_pair, sched, 
                        mob_last_assessed_date,
                        mob_eff,
                        mob_basis(mob_open_billed_prin, dsi_principal, mob_next_bill_idx, bill_dates.len()),
                        &mob_bal_mod_history,
                        has_upcoming_bill.then(|| mob_period_ppy_at(sched, mob_next_bill_idx)),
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
                mob_early_assessed.clear();
                mob_next_bill_idx = bill_dates.partition_point(|&(_, d)| d <= mob_last_assessed_date);
                settled_as_payoff_or_near_payoff = true;
            } else if (mob_after_last_due && mob_pays_int_or_prin)
                || clears_principal.is_some_and(|need| net_cash >= need)
            {
                // Issue #49 Rule 2 (near-payoff) & #141 (post-maturity): pays all principal (or after last due) ->
                // accrue stub interest to mob_eff and leave exact shortfall owed without closing!
                if stub_preview > 0 {
                    let wps = wps_for_bill(mob_sm_pair, sched, mob_last_assessed_date, mob_eff, mob_next_bill_idx, &bills, &bill_dates, &period_anchor_days);
                    let stub = compute_mob_partial_stub(mob_sm_pair, sched, 
                        mob_last_assessed_date,
                        mob_eff,
                        mob_basis(mob_open_billed_prin, dsi_principal, mob_next_bill_idx, bill_dates.len()),
                        &mob_bal_mod_history,
                        has_upcoming_bill.then(|| mob_period_ppy_at(sched, mob_next_bill_idx)),
                        wps,
                        Some(&mut accrual_lines),
                        "Monthly-on-balance partial-month near-payoff accrual",
                    )?;
                    dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, stub, "mobUnpaidInterestCents")?;
                }
                // When the last bill was charged ahead, its month is already charged through its due date (#324).
                mob_last_assessed_date = mob_last_assessed_date.max(mob_eff);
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
                .unwrap_or_else(|| sched.active_freq.default_early_payment_window_days());
            let bd_known_at_eff = sched.bill_dates_known_on(mob_eff, &bill_dates);
            let early_win_check = |idx: usize| -> bool {
                idx < bills.len()
                    && dep_early_window > 0
                    && {
                        let de = mob_eff.days_between(bd_known_at_eff[idx].1);
                        de > 0 && de <= dep_early_window as i64
                    }
            };
            let mut early_assessed_first_bi: Option<usize> = None;
            let mut multi_early_eligible = false;
            if !settled_as_payoff_or_near_payoff && can_reach_interest {
                let in_early_window = early_win_check(mob_next_bill_idx);
                if in_early_window {
                    let near_payoff_skips_early = if stub_preview <= 0 && pays("PRINCIPAL") {
                        let next_bi_basis = mob_basis(
                            mob_open_billed_prin,
                            dsi_principal,
                            mob_next_bill_idx,
                            bill_dates.len(),
                        );
                        let next_bi_int = if next_bi_basis > 0 {
                            let next_bi_rate = rate_timeline.effective_rate_at(mob_last_assessed_date);
                            let next_bi_ppy = mob_period_ppy_at(sched, mob_next_bill_idx);
                            round_whole_period_interest(
                                next_bi_basis,
                                next_bi_rate,
                                next_bi_ppy,
                                input.rounding_mode,
                                "mobEarlyNearPayoffInt",
                            )?
                        } else {
                            0
                        };
                        next_bi_int > 0
                            && clears_principal
                                .is_some_and(|need| net_cash + next_bi_int > need.min(full_payoff_needed))
                    } else {
                        false
                    };
                    if near_payoff_skips_early {
                        settled_as_payoff_or_near_payoff = true;
                    } else {
                        let assessed_cutoff = mob_eff.max(mob_last_assessed_date);
                        let has_unpaid_past_or_current_bill = bills
                            .iter()
                            .zip(bill_dates.iter())
                            .any(|(b, &(_, dy))| dy <= assessed_cutoff && b.remaining_due_cents > 0);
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
                                } else if due_ymd <= assessed_cutoff {
                                    let open_fee = if open_ymd <= mob_eff { fee } else { 0 };
                                    due = checked_add_i64(due, (b.remaining_due_cents - open_fee).max(0), "dueBillsCents")?;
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
                            let prev_ob = mob_open_billed_prin;
                            let lines_start = accrual_lines.len();
                            assess_mob_bill(&mut mob_open_billed_prin, mob_sm_pair, sched, 
                                bi,
                                dsi_principal,
                                &mut dsi_unpaid_interest,
                                &mut mob_at_end_deferred_int,
                                &mut mob_at_end_released,
                                &mut mob_last_assessed_date,
                                &mob_bal_mod_history,
                                &mut bills,
                                &bd_known_at_eff,
                                &period_anchor_days,
                                &is_io_bill,
                                &mut accrual_lines,
                                0,
                                parsed_int_adjs.len(),
                            )?;
                            mob_early_assessed.push((
                                bi,
                                prev_la,
                                dsi_unpaid_interest.saturating_sub(prev_ui),
                                mob_at_end_deferred_int.saturating_sub(prev_ae),
                                mob_open_billed_prin.saturating_sub(prev_ob),
                                lines_start,
                                accrual_lines.len(),
                                mob_cap_idx,
                                mob_sa_idx,
                                mob_forgive_idx,
                                ChargedAhead {
                                    paid_on: mob_eff,
                                    from: prev_la,
                                    due: mob_last_assessed_date,
                                    principal: mob_basis(prev_ob, dsi_principal, bi, bill_dates.len()),
                                    interest: dsi_unpaid_interest - prev_ui + mob_at_end_deferred_int - prev_ae,
                                    changes_seen: mob_bal_mod_history.len(),
                                },
                            ));
                            early_assessed_first_bi = Some(bi);
                            multi_early_eligible = !dep_excess_to_prin;
                        }
                    }
                }
            }

            // Expose multi-bill early-window state to the allocation loop below (#211 Small #2).
            mob_settled_as_payoff = settled_as_payoff_or_near_payoff;
            (multi_early_eligible, early_assessed_first_bi, dep_early_window, can_reach_interest)
        } else {
            (false, None, 0u32, false)
        };

        if applied_now && net_cash > 0 {
            sched.snapshot_recalc_balance_before_payments(
                mob_eff,
                live_recalc_idx,
                dsi_principal,
                dsi_unpaid_interest,
                None,
                &bills,
                &bill_dates,
            )?;
            sched.snapshot_modify_keep_before_payments(
                mob_eff,
                modify_idx,
                dsi_principal,
                dsi_unpaid_interest,
                set_aside_cents,
                &bills,
                &bill_dates,
                &deferred_carried_after,
                &next_bill_carried_after,
                &at_end_carried_after,
                Some(mob_at_end_deferred_int),
            )?;
        }
        let loan_prin_before = dsi_principal;
        let bill_rem_before: Vec<i64> = bills.iter().map(|b| b.remaining_due_cents).collect();
        let moved_by_days_before = moved_by_days_on(&mob_bal_mod_history, mob_eff);
        let mut remaining = if overdue_part > 0 { overdue_part } else { net_cash };
        let mut held_cash = if overdue_part > 0 { net_cash - overdue_part } else { 0i64 };
        let mut dep_fees = 0i64;
        let mut early_bill_fees = 0i64;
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

        let bd_known_at_mob_eff = sched.bill_dates_known_on(mob_eff, &bill_dates);
        let mob_early_win_check = |idx: usize| -> bool {
            idx < bill_dates.len()
                && mob_dep_early_window > 0
                && {
                    let de = mob_eff.days_between(bd_known_at_mob_eff[idx].1);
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
                let prev_ob = mob_open_billed_prin;
                let lines_start = accrual_lines.len();
                assess_mob_bill(&mut mob_open_billed_prin, mob_sm_pair, sched, 
                    bi,
                    dsi_principal,
                    &mut dsi_unpaid_interest,
                    &mut mob_at_end_deferred_int,
                    &mut mob_at_end_released,
                    &mut mob_last_assessed_date,
                    &mob_bal_mod_history,
                    &mut bills,
                    &bd_known_at_mob_eff,
                    &period_anchor_days,
                    &is_io_bill,
                    &mut accrual_lines,
                    dep_int + dep_prin,
                    parsed_int_adjs.len(),
                )?;
                mob_early_assessed.push((
                    bi,
                    prev_la,
                    dsi_unpaid_interest.saturating_sub(prev_ui),
                    mob_at_end_deferred_int.saturating_sub(prev_ae),
                    mob_open_billed_prin.saturating_sub(prev_ob),
                    lines_start,
                    accrual_lines.len(),
                    mob_cap_idx,
                    mob_sa_idx,
                    mob_forgive_idx,
                    ChargedAhead {
                        paid_on: mob_eff,
                        from: prev_la,
                        due: mob_last_assessed_date,
                        principal: mob_basis(prev_ob, dsi_principal, bi, bill_dates.len()),
                        interest: dsi_unpaid_interest - prev_ui + mob_at_end_deferred_int - prev_ae,
                        changes_seen: mob_bal_mod_history.len(),
                    },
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
                                // #366: The regular amount already paid this bill before it opened: its fee is no part of what a later bill is short of.
                                early_bill_fees = checked_add_i64(early_bill_fees, fee_beyond_bill(b, pf), "earlyBillFeesCents")?;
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
                        let old_ob = mob_open_billed_prin;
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
                            mob_open_billed_prin = new_ob;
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
        let dated_fees_this_dep = checked_add_i64(
            (dep_fees - per_term_fees_this_dep).max(0),
            early_bill_fees,
            "datedFeesThisDepCents",
        )?;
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
            let _ = sched.credit_dated_fee_gaps(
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
        sched.principal_beyond_bills(mob_eff, excess_prin_reported);
        let on_due = bill_allocs
            .iter()
            .filter(|a| Ymd::parse(&a.due_date).is_some_and(|d| d <= mob_eff))
            .fold((0i64, 0i64), |(i, p), a| {
                (i.saturating_add(a.allocated_interest_cents), p.saturating_add(a.allocated_principal_cents))
            });
        sched.paid_beyond_due_bills(mob_eff, dep_int, dep_prin, on_due, 1);
        sched.charged_ahead_on(
            mob_eff,
            mob_early_assessed.iter().map(|e| e.10.interest).fold(0i64, i64::saturating_add).saturating_sub(ahead_before),
        );
        let moved_by_days = moved_by_days_before - moved_by_days_on(&mob_bal_mod_history, mob_eff);
        let beyond_by_days = if dep_split_by_days { excess_prin_reported } else { 0 };
        sched.catch_up_counted_by_days(mob_eff, (moved_by_days - beyond_by_days).max(0));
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
            mob_early_assessed.clear();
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
        sched.mark_later_skip_months(ref_d, &bills, &bill_dates);
        while mob_rf_lc_idx < mob_lifecycle_dates.len() && mob_lifecycle_dates[mob_rf_lc_idx] < ref_d {
            let d = mob_lifecycle_dates[mob_rf_lc_idx];
            mob_rf_lc_idx += 1;
            advance_mob_to(&mut mob_open_billed_prin, mob_sm_pair, &mut bal_mod_reopens_mob, sched, 
                d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early,
                &mut bills, &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines, mob_int_adj_idx,
            )?;
            apply_mob_int_adjs_up_to(&mut mob_open_billed_prin, d, &mut mob_int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_bal_mod_history)?;
            while mob_forgive_idx < forgive_events.len()
                && forgive_events[mob_forgive_idx].0 <= d
                && !forgive_events[mob_forgive_idx].5
            {
                let fd = forgive_events[mob_forgive_idx].0;
                apply_mob_forgiveness_up_to(&mut mob_open_billed_prin, mob_sm_pair, &mut bal_mod_reopens_mob, sched, 
                    fd, true, &mut mob_forgive_idx, &mut mob_int_adj_idx, &mut dsi_principal,
                    &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int, &mut mob_at_end_released,
                    &mut set_aside_cents, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                    &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut total_forgiven_cents, &mut written_off_small_balance_cents,
                    &mut paid_off_date, &mut mob_paid_off_early, &mut dated_fees, &mut bills,
                    &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                    &mut mob_early_assessed, &mut unused_interest_credit_cents,
                )?;
            }
            while mob_forgive_idx < forgive_events.len()
                && forgive_events[mob_forgive_idx].0 <= d
                && setup.small_balance_wo_change_idx == Some(forgive_events[mob_forgive_idx].1)
            {
                let fd = forgive_events[mob_forgive_idx].0;
                apply_mob_forgiveness_up_to(&mut mob_open_billed_prin, mob_sm_pair, &mut bal_mod_reopens_mob, sched, 
                    fd, false, &mut mob_forgive_idx, &mut mob_int_adj_idx, &mut dsi_principal,
                    &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int, &mut mob_at_end_released,
                    &mut set_aside_cents, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                    &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut total_forgiven_cents, &mut written_off_small_balance_cents,
                    &mut paid_off_date, &mut mob_paid_off_early, &mut dated_fees, &mut bills,
                    &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                    &mut mob_early_assessed, &mut unused_interest_credit_cents,
                )?;
            }
            apply_mob_cap_and_set_aside_up_to(&mut mob_open_billed_prin, mob_sm_pair, &mut bal_mod_reopens_mob, sched, 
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
                advance_mob_to(&mut mob_open_billed_prin, mob_sm_pair, &mut bal_mod_reopens_mob, sched, 
                    d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                    &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                    &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early,
                    &mut bills, &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines, mob_int_adj_idx,
                )?;
                apply_mob_int_adjs_up_to(&mut mob_open_billed_prin, d, &mut mob_int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_bal_mod_history)?;
                // #190: Charge pre-modify stub before settling Phase A ahead of a refund, and mark the open bill BY_DAYS.
                if !sched.modify_settled[mi] && d > mob_last_assessed_date && dsi_principal > 0 {
                    let wps = wps_for_bill(mob_sm_pair, sched, mob_last_assessed_date, d, mob_next_bill_idx, &bills, &bill_dates, &period_anchor_days);
                    let pre_stub = compute_mob_partial_stub(mob_sm_pair, sched, 
                        mob_last_assessed_date,
                        d,
                        mob_basis(mob_open_billed_prin, dsi_principal, mob_next_bill_idx, bill_dates.len()),
                        &mob_bal_mod_history,
                        None,
                        wps,
                        Some(&mut accrual_lines),
                        "Monthly-on-balance pre-modify stub",
                    )?;
                    dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, pre_stub, "mobPreModifyStub")?;
                    mob_last_assessed_date = d;
                    if let Some(open) = bills.get(mob_next_bill_idx) {
                        sched.mob_forced_by_days.insert(open.bill_no);
                    }
                }
                sched.settle_modify_phase_a(
                    mi, &mut dsi_principal, &mut dsi_unpaid_interest,
                    Some(&mut mob_at_end_deferred_int), &mut set_aside_cents,
                    &mut total_forgiven_cents, &mut total_capitalized_principal_cents,
                    &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents,
                )?;
            }
        }
        advance_mob_to(&mut mob_open_billed_prin, mob_sm_pair, &mut bal_mod_reopens_mob, sched, 
            ref_d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
            &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
            &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early,
            &mut bills, &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines, mob_int_adj_idx,
        )?;
        reopen_bills_after_advance!();
        let was_paid_off = mob_paid_off_early
            || (dsi_principal == 0 && set_aside_cents == 0 && dsi_unpaid_interest <= 0);
        // Refunds of one payoff that follow one another are one refund: the bills carry all of it (#279).
        let due_unpaid = bills.iter().zip(bill_dates.iter()).any(|(b, &(_, d))| d <= ref_d && b.remaining_due_cents > 0);
        let goes_on = refund_chain.filter(|chain| {
            !was_paid_off
                && !due_unpaid
                && chain.changes_seen == dsi_bal_mod_idx
                && !mob_lifecycle_dates.iter().any(|&d| chain.last_refund <= d && d < ref_d)
                && bill_dates.last().is_some_and(|&(_, d)| d > ref_d)
        });
        let nsc_rf = sched.non_slice_credits_for(&bills);
        sync_bill_payment_slices_to_totals(&mut bills, &mut deposit_traces, &nsc_rf);
        let charged_early: Vec<(usize, Ymd, i64)> =
            mob_early_assessed.iter().map(|e| (e.0, e.10.paid_on, e.10.interest)).collect();
        split_bill_lines_like_payments(&mut bills, &mut deposit_traces, Some(input), &charged_early);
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
        let ahead_before: i64 = mob_early_assessed.iter().map(|e| e.10.interest).fold(0i64, i64::saturating_add);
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
                mob_paid_off_early = false;
                unused_interest_credit_cents = 0;
                while mob_next_bill_idx < bill_dates.len() && bill_dates[mob_next_bill_idx].1 <= ref_d {
                    mob_last_assessed_date = bill_dates[mob_next_bill_idx].1;
                    mob_next_bill_idx += 1;
                }
                // Keep the period's own start date: `mob_bal_mod_history` splits by days so days before `ref_d` accrue $0 (#153).
            }
            let before_p = dsi_principal;
            let old_ob = mob_open_billed_prin;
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
                mob_open_billed_prin = new_ob;
                // Always split by days so zero interest is charged for days before `ref_d` (#147).
                push_mob_basis_delta(
                    &mut mob_bal_mod_history, ref_d, before_p, dsi_principal, old_ob, new_ob, true, None, 0,
                );
            }
            while let Some(&(ebi, prev_la, d_ui, d_ae, d_ob, ln_start, ln_end, c_i, s_i, f_i, _)) =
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
                    mob_open_billed_prin = mob_open_billed_prin.saturating_sub(d_ob).max(0);
                    if ln_end > ln_start && accrual_lines.len() >= ln_end {
                        accrual_lines.drain(ln_start..ln_end);
                    }
                } else {
                    break;
                }
            }
            sched.charged_ahead_on(
                ref_d,
                mob_early_assessed.iter().map(|e| e.10.interest).fold(0i64, i64::saturating_add).saturating_sub(ahead_before),
            );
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
                    active_sm_pair, mob_period_by_days, &mut bills, &bill_dates,
                    &mut deposit_traces, &mut bill_reopen_due_floor, rate_timeline,
                )?;
            }
        }
    }
    while mob_lc_idx < mob_lifecycle_dates.len() && mob_lifecycle_dates[mob_lc_idx] <= snapshot {
        let d = mob_lifecycle_dates[mob_lc_idx];
        mob_lc_idx += 1;
        reopen_by_advance_up_to!(d);
        run_mob_lifecycle_day(d, sched, &mut bal_mod_reopens_mob, &mut mob_early_assessed, &mut mob_open_billed_prin, &mut mob_sm_pair, &mut mob_forgive_idx, &mut mob_int_adj_idx, &mut mob_cap_idx, &mut mob_sa_idx, &mut re_age_idx, &mut modify_idx, &mut frequency_idx, &mut live_recalc_idx, &mut live_recalc_occurred, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int, &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date, &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early, &mut set_aside_cents, &mut total_capitalized_principal_cents, &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents, &mut total_forgiven_cents, &mut written_off_small_balance_cents, &mut total_overpayment_cents, &mut unused_interest_credit_cents, &mut paid_off_date, &mut active_regular_pmt, &mut active_sm_pair, &mut post_last_bill_anchor, &mut bills, &mut bill_dates, &mut deferred_carried_after, &mut next_bill_carried_after, &mut at_end_carried_after, &mut period_anchor_days, &mut is_io_bill, &mut dated_fees, &mut accrual_lines, &mut deposit_traces, &mut modifications_records, &mut warnings)?;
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
    advance_mob_to(&mut mob_open_billed_prin, mob_sm_pair, &mut bal_mod_reopens_mob, sched, 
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
        mob_int_adj_idx,
    )?;
    apply_mob_int_adjs_up_to(&mut mob_open_billed_prin, 
        snapshot,
        &mut mob_int_adj_idx,
        &mut dsi_principal,
        &mut dsi_unpaid_interest,
        &mut mob_bal_mod_history,
    )?;
    reopen_bills_after_advance!();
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
    sched.principal_moves = mob_bal_mod_history
        .iter()
        .filter(|m| m.2)
        .map(|m| (m.0, m.1))
        .collect();
    sched.take_advance_payment(snapshot, &mut active_regular_pmt);
    closing_regular_pmt = active_regular_pmt;
    sched.apply_live_recalc_up_to(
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
            if p_due <= mob_last_assessed_date {
                continue;
            }
            let p_anc = period_anchor_days.get(bi).copied().unwrap_or(effective_first_anchor);
            let (has_mid_split, r_m, _) = mob_period_rate_plan(
                rate_timeline,
                rate_overrides_m,
                effective_base_rate_m,
                p_start,
                p_due,
                mob_period_by_days,
                None,
            );
            let p_freq = sched.period_freqs.get(bi).copied().unwrap_or(sched.active_freq);
            let is_whole_std = p_freq.is_whole_period(
                p_start,
                p_due,
                p_anc,
                sched.period_sm_pairs.get(bi).copied().unwrap_or(active_sm_pair),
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
                || sched.mob_forced_by_days.contains(&bills[bi].bill_no)
            {
                let wps = wps_for_bill(mob_sm_pair, sched, p_start, p_due, bi, &bills, &bill_dates, &period_anchor_days);
                compute_mob_partial_stub(mob_sm_pair, sched, 
                    p_start,
                    p_due,
                    dsi_principal,
                    &mob_bal_mod_history,
                    (!is_whole_std && !sched.mob_forced_by_days.contains(&bills[bi].bill_no))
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
            if let Some(own) = sched.skipped_month_int.get_mut(bi) {
                *own = mi;
            }
            let no = bills[bi].bill_no;
            if sched.skipped_set.contains(&no) || sched.io_closed.contains(&no) {
                continue;
            }
            let (asked, _) = sched.io_asks(bi, &bills, &is_io_bill);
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
        let nsc_mob_end = sched.non_slice_credits_for(&bills);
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
            let saved_smi = sched.skipped_month_int.clone();
            let saved_ob_range = mob_open_billed_prin;
            let mut pr_lines = Vec::new();
            for offset in 0..=span {
                let d = snapshot.add_days(offset);
                if !pr_paid_early {
                    pr_lines.clear();
                    advance_mob_to(&mut mob_open_billed_prin, mob_sm_pair, &mut bal_mod_reopens_mob, sched, 
                        d, &mut pr_prin, &mut pr_ui, &mut pr_ae, &mut pr_ae_rel,
                        &mut pr_next_bi, &mut pr_last_ass, &mut pr_bm, &mut pr_mh,
                        &mut pr_paid_early, &mut pr_bills, &bill_dates,
                        &period_anchor_days, &is_io_bill, &mut pr_lines, parsed_int_adjs.len(),
                    )?;
                }
                let mut ui_d = pr_ui;
                if !pr_paid_early && pr_prin > 0 && d > pr_last_ass {
                    let has_up = pr_next_bi < bill_dates.len()
                        && d < bill_dates[pr_next_bi].1
                        && !sched.mob_forced_by_days.contains(&pr_bills[pr_next_bi].bill_no);
                    let wps = wps_for_bill(mob_sm_pair, sched, pr_last_ass, d, pr_next_bi, &pr_bills, &bill_dates, &period_anchor_days);
                    let stub = compute_mob_partial_stub(mob_sm_pair, sched, 
                        pr_last_ass,
                        d,
                        mob_basis(mob_open_billed_prin, pr_prin, pr_next_bi, bill_dates.len()),
                        &pr_mh,
                        has_up.then(|| mob_period_ppy_at(sched, pr_next_bi)),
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
            mob_open_billed_prin = saved_ob_range;
            sched.skipped_month_int = saved_smi;
            **out_slot = Some(pr_days);
        }
    }
    mob_closing_last_assessed = Some(mob_last_assessed_date);
    run.mob_closing_next_bill_idx = mob_next_bill_idx;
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
            sched.io_asks(li, &bills, &is_io_bill).1.max(0)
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
        mob_open_billed_prin.min(dsi_principal)
    } else {
        0
    };

    // Rule 5: Partial-month payoff accrual (or unused-day payoff credit, #74) from last assessed due date to snapshot (#37, #56, #74, #76)
    if !mob_paid_off_early && dsi_principal > 0 {
        if snapshot > mob_last_assessed_date {
            let has_upcoming_bill = mob_next_bill_idx < bill_dates.len()
                && snapshot < bill_dates[mob_next_bill_idx].1
                && !sched.mob_forced_by_days.contains(&bills[mob_next_bill_idx].bill_no);
            let stub = compute_mob_partial_stub_with_split(mob_sm_pair, sched, 
                mob_last_assessed_date,
                snapshot,
                mob_basis(mob_open_billed_prin, dsi_principal, mob_next_bill_idx, bill_dates.len()),
                &mob_bal_mod_history,
                has_upcoming_bill.then(|| mob_period_ppy_at(sched, mob_next_bill_idx)),
                None,
                Some(&mut accrual_lines),
                "Monthly-on-balance partial-month payoff accrual",
                Some(&mut mob_closing_split),
            )?;
            if mob_closing_split.is_some()
                && mob_next_bill_idx < bill_dates.len()
                && snapshot < bill_dates[mob_next_bill_idx].1
            {
                let wps_complete = wps_for_bill(mob_sm_pair, sched, 
                    mob_last_assessed_date,
                    bill_dates[mob_next_bill_idx].1,
                    mob_next_bill_idx,
                    &bills,
                    &bill_dates,
                    &period_anchor_days,
                );
                if wps_complete.is_some() {
                    compute_mob_partial_stub_with_split(mob_sm_pair, sched, 
                        mob_last_assessed_date,
                        snapshot,
                        mob_basis(mob_open_billed_prin, dsi_principal, mob_next_bill_idx, bill_dates.len()),
                        &mob_bal_mod_history,
                        None,
                        wps_complete,
                        None,
                        "",
                        Some(&mut mob_closing_split_wps),
                    )?;
                }
            }
            // #319 Point 3: capture exact dated mid-period split deltas inside `(mob_last_assessed_date, snapshot]`
            // so the next run replays `WHOLE`-mode splits identically from `mob_last_assessed_date`.
            let has_anchor_change_to_snap = matches!(
                input.convention,
                DayCountConvention::Thirty360
                    | DayCountConvention::Thirty360Us
                    | DayCountConvention::ActualActualIcma
            ) && {
                let as_sched = &sched.anchor_schedule;
                let start_anc = as_sched
                    .iter()
                    .rev()
                    .find(|(ad, _)| *ad <= mob_last_assessed_date)
                    .map(|(_, a)| *a)
                    .or(effective_anchor_opt);
                as_sched
                    .iter()
                    .any(|&(ad, a)| ad > mob_last_assessed_date && ad <= snapshot && Some(a) != start_anc)
            };
            if !rate_timeline.has_suspension_in(mob_last_assessed_date, snapshot)
                && !rate_overrides_m
                    .iter()
                    .any(|&(rd, _)| rd > mob_last_assessed_date && rd <= snapshot)
                && !in_waived_month(sched, mob_last_assessed_date, snapshot)
                && !(opening_mob_split.is_some() && mob_last_assessed_date == opening_mob_anchor)
                && !has_anchor_change_to_snap
            {
                let mut agg: Vec<(Ymd, i64)> = mob_bal_mod_history
                    .iter()
                    .copied()
                    .filter(|&(d, a, split)| split && a != 0 && d > mob_last_assessed_date && d <= snapshot)
                    .map(|(d, a, _)| (d, a))
                    .collect();
                agg.sort_by_key(|&(d, _)| d);
                let mut merged: Vec<(Ymd, i64)> = Vec::with_capacity(agg.len());
                for (d, a) in agg {
                    if let Some(last) = merged.last_mut().filter(|(ld, _)| *ld == d) {
                        last.1 = last.1.saturating_add(a);
                    } else {
                        merged.push((d, a));
                    }
                }
                mob_closing_split_deltas = merged
                    .into_iter()
                    .filter(|&(_, a)| a != 0)
                    .map(|(d, delta_cents)| ServicingOpeningSplitDelta {
                        date: d.to_iso(),
                        delta_cents,
                    })
                    .collect();
            }
            mob_closing_stub_interest = stub;
            dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, stub, "mobPayoffStubCents")?;
            // Only once strictly past the term's last due date (ADR 0016, #246), where `#15 Case 1`
            // places the stub on that final bill.
            let term_last_due_mob = bill_dates.last().map(|&(_, d)| d);
            if term_last_due_mob.is_some_and(|ld| ld < snapshot) {
                run.post_maturity_interest_cents = mob_closing_stub_interest.max(0);
            }
        } else if (input.credit_unused_days_on_payoff.is_on() || mob_period_by_days) && snapshot < mob_last_assessed_date {
            for c in opening_charged_ahead.iter().chain(mob_early_assessed.iter().map(|e| &e.10)) {
                if c.due <= snapshot {
                    continue;
                }
                // The next run needs the last stretch of the month only: the days before it are used up.
                let mut split: Option<(Ymd, i64, Option<i64>)> = None;
                compute_mob_partial_stub_with_split(
                    mob_sm_pair, sched, c.from, c.paid_on, c.principal,
                    &mob_bal_mod_history[..c.changes_seen], None, None, None, "", Some(&mut split),
                )?;
                let (from, before) = split.map_or((c.from, 0), |(d, interest, _)| (d, interest));
                mob_closing_charged_ahead.push(ServicingOpeningPrepaidPeriod {
                    period_start: from.to_iso(),
                    due_date: c.due.to_iso(),
                    opening_balance_cents: c.principal,
                    paid_interest_cents: (c.interest - before).max(0),
                    charged_on: Some(c.paid_on.to_iso()),
                    interest_only: false,
                });
            }
            if input.credit_unused_days_on_payoff.is_on() {
                let credit =
                    unused_days_credit(mob_sm_pair, sched, snapshot, &mob_early_assessed, &mob_bal_mod_history)?;
                unused_interest_credit_cents = checked_add_i64(
                    unused_interest_credit_cents,
                    credit,
                    "unusedInterestCreditCents",
                )?;
            }
        }
    }
    if mob_at_end_deferred_int > 0 {
        closing_at_end_int = mob_at_end_deferred_int;
        closing_at_end_int_for_snap = mob_at_end_deferred_int;
        dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, mob_at_end_deferred_int, "mobPayoffAtEndCents")?;
    }
    if dsi_principal > 0
        || set_aside_cents > 0
        || dsi_unpaid_interest > 0
        || mob_at_end_deferred_int > 0
        || sum_unpaid_fees_at(snapshot, &bills, &bill_dates, &dated_fees)? > 0
    {
        paid_off_date = None;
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
    run.mob_closing_split_deltas = mob_closing_split_deltas;
    run.mob_closing_charged_ahead = mob_closing_charged_ahead;
    run.mob_closing_charged_early = mob_early_assessed.iter().map(|e| (e.0, e.10.interest)).collect();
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
