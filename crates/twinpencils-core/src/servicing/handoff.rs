use super::engine::evaluate_servicing_loan_inner;
use super::helpers::*;
use super::post_loop::*;
use super::types::*;
use crate::calendar::{decode_us30_anchor, encode_icma_anchor, us30_period_clamps_31st, DayCountConvention};
use crate::date::Ymd;
use crate::rounding::round_rational;
use crate::dsi::{accrue_across_rates_and_anchors, accrue_across_rates_exact};
use crate::{checked_add_i64, checked_sub_i64, i128_to_i64_checked};
use std::collections::HashSet;

/// Build `closingSnapshot.unpaidBills` with distributed `remainingPrincipalCents` capped by
/// `principal_and_set_aside` so a zero-principal loan (or capped maturity bill) never leaks stale
/// principal onto `closingSnapshot.unpaidBills` (#270, #292). Money set aside is on the bills as well.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_closing_unpaid_bills(
    bills: &[ServicingBill],
    bill_dates: &[(Ymd, Ymd)],
    snapshot: Ymd,
    principal_and_set_aside: i64,
    interest_only_as_billed: bool,
    opening: Option<&ServicingOpeningState>,
    bill_reopen_due_floor: &[Option<Ymd>],
    delinquency_threshold_cents: i64,
    delinquency_threshold_pct_bps: Option<i64>,
    post_maturity_interest_cents: i64,
    last_bill_orig_total_due: Option<i64>,
    unpaid_fees_packed_in_bill: i64,
    dated_fees: &[DatedFeeState],
) -> Vec<ServicingOpeningUnpaidBill> {
    let last_nz = bills.iter().rposition(|b| b.total_due_cents > 0);
    let pmi = post_maturity_interest_cents.max(0);
    let pct_status = delinquency_threshold_pct_bps.map(|p| {
        pct_rule_status_remaining(bills, p, opening, pmi, last_bill_orig_total_due)
    });
    let mut matched_late_fee_indices: HashSet<usize> = HashSet::new();
    let mut prin_budget = principal_and_set_aside.max(0);
    let mut fee_strip_budget = unpaid_fees_packed_in_bill.max(0);
    bills
        .iter()
        .zip(bill_dates.iter())
        .enumerate()
        .filter(|(_, (b, &(_, d)))| b.remaining_due_cents > 0 && d <= snapshot)
        .filter_map(|(i, (b, &(_, due)))| {
            // A late payment pays more interest than its bill lists, and a refund gives principal back first.
            // Neither part can be more than what is still due on the bill, or the next `opening` refuses this snapshot (#158).
            let raw_int = (b.scheduled_interest_cents - b.paid_interest_cents).clamp(0, b.remaining_due_cents);
            let raw_prin = (b.scheduled_principal_cents - b.paid_principal_cents).clamp(0, b.remaining_due_cents - raw_int);
            let raw_fees = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
            // `build_forecast_and_summary` can pack loan-level `unpaid_fees_now` into a `due == snapshot`
            // bill's `remaining_due_cents` without increasing `scheduled_fees_cents` (#249/#270).
            // Strip that duplicate fee portion because `closingSnapshot.unpaidFeesCents` carries it separately.
            let mut rem_cents = b.remaining_due_cents;
            if due == snapshot && fee_strip_budget > 0 {
                let excess_unclassified = rem_cents
                    .saturating_sub(raw_int.saturating_add(raw_prin).saturating_add(raw_fees))
                    .max(0);
                let strip = excess_unclassified.min(fee_strip_budget);
                rem_cents = rem_cents.saturating_sub(strip);
                fee_strip_budget = fee_strip_budget.saturating_sub(strip);
            }
            if rem_cents <= 0 {
                return None;
            }
            let raw_int = raw_int.clamp(0, rem_cents);
            let raw_prin = raw_prin.clamp(0, rem_cents - raw_int);
            let principal = raw_prin.min(prin_budget);
            prin_budget = prin_budget.saturating_sub(principal);
            let mut displaced = raw_prin.saturating_sub(principal);
            // An `AMORTIZED` bill lists its own interest only. Its total stays as billed (#292).
            if interest_only_as_billed {
                displaced = 0;
            }
            let interest = raw_int
                .saturating_add(displaced)
                .clamp(0, (rem_cents - principal).max(0));
            let orig_base = if Some(i) == last_nz {
                last_bill_orig_total_due.unwrap_or_else(|| bill_pct_rule_base(b, opening))
            } else {
                bill_pct_rule_base(b, opening)
            };
            let mut delinquency_remaining_cents = None;
            let delinquency_satisfied = if let Some(s) = pct_status.as_ref() {
                // #367: Only a bill that one payment closed for this rule. A bill that is open by less than the limit still takes the
                // next money first, and that money no longer counts for the bill after it.
                delinquency_remaining_cents = s.get(i).copied().filter(|&r| r > 0 && r < rem_cents);
                (s.get(i).copied().unwrap_or(rem_cents) == 0).then_some(true)
            } else if delinquency_threshold_cents > 0 && i + 1 == bills.len() && due <= snapshot {
                let owed_ex_pmi = rem_cents.max(0).saturating_sub(pmi);
                let opening_sat = opening.is_some_and(|op| {
                    op.unpaid_bills.iter().any(|ub| {
                        ub.due_date == b.due_date
                            && ub.delinquency_satisfied == Some(true)
                            && owed_ex_pmi <= ub.remaining_cents.max(0)
                    })
                });
                (opening_sat || owed_ex_pmi <= delinquency_threshold_cents).then_some(true)
            } else {
                None
            };
            // #319 Point 2: record unwaived LATE fees already charged for this bill (plus any
            // carried from `opening`) so a handoff never assesses a duplicate auto late fee.
            let next_due_opt = bill_dates.get(i + 1).map(|&(_, nd)| nd);
            let mut charged_late = opening
                .and_then(|op| {
                    op.unpaid_bills
                        .iter()
                        .find(|ub| ub.due_date == b.due_date)
                        .and_then(|ub| ub.charged_late_fee_cents)
                })
                .unwrap_or(0);
            for (fi, df) in dated_fees.iter().enumerate() {
                if matched_late_fee_indices.contains(&fi)
                    || df.kind != DatedFeeKind::Late
                    || df.effective_date > snapshot
                    || df.waived_date.is_some_and(|w| snapshot >= w)
                    || df.amount_cents <= 0
                {
                    continue;
                }
                let matches = match df.bill_due_date {
                    Some(bdd) => bdd == due,
                    None => df.effective_date >= due && next_due_opt.is_none_or(|nd| df.effective_date < nd),
                };
                if matches {
                    charged_late = charged_late.saturating_add(df.amount_cents);
                    matched_late_fee_indices.insert(fi);
                }
            }
            Some(ServicingOpeningUnpaidBill {
                due_date: b.due_date.clone(),
                remaining_cents: rem_cents,
                remaining_principal_cents: Some(principal),
                remaining_interest_cents: Some(interest),
                past_due_since: bill_reopen_due_floor
                    .get(i)
                    .and_then(|day| *day)
                    .filter(|&day| day > due)
                    .map(|day| day.to_iso()),
                delinquency_satisfied,
                delinquency_remaining_cents,
                original_total_due_cents: (orig_base > rem_cents).then_some(orig_base),
                charged_late_fee_cents: (charged_late > 0).then_some(charged_late),
            })
        })
        .collect()
}

/// Reconcile `AMORTIZED` `amort_post_near_payoff_final` interest split against
/// `closing_unpaid_bills` so billed interest is never double-counted (#268, #283).
fn reconcile_amort_np_closing_interest(
    closing_unpaid_bills: &mut Vec<ServicingOpeningUnpaidBill>,
    np_d: Ymd,
    np_i: i64,
    closing_at_end_int: i64,
    accrued_interest_to_snapshot_cents: i64,
    snapshot: Ymd,
) -> (i64, i64, Option<String>) {
    let unpaid_bills_int_sum: i64 = closing_unpaid_bills
        .iter()
        .filter_map(|ub| ub.remaining_interest_cents)
        .fold(0i64, i64::saturating_add);
    let np_avail = (np_i - closing_at_end_int).max(0);
    let snap_avail = (accrued_interest_to_snapshot_cents - closing_at_end_int).max(0);
    if np_avail >= unpaid_bills_int_sum {
        (
            np_avail - unpaid_bills_int_sum,
            (accrued_interest_to_snapshot_cents - np_i).max(0),
            Some(np_d.to_iso()),
        )
    } else if snap_avail >= unpaid_bills_int_sum {
        (
            snap_avail - unpaid_bills_int_sum,
            0,
            Some(snapshot.to_iso()),
        )
    } else {
        // #283: Unpaid bills over-list interest relative to what is still owed; trim them
        // sequentially so the resumed loan never charges the same interest twice.
        let mut rem_avail = snap_avail;
        for ub in closing_unpaid_bills.iter_mut() {
            let listed = ub.remaining_interest_cents.unwrap_or(0).max(0);
            let owed = listed.min(rem_avail);
            rem_avail -= owed;
            if owed < listed {
                ub.remaining_interest_cents = Some(owed);
                ub.remaining_cents = (ub.remaining_cents - (listed - owed)).max(0);
            }
        }
        closing_unpaid_bills.retain(|ub| ub.remaining_cents > 0);
        (0, 0, Some(snapshot.to_iso()))
    }
}

/// Recompute `closing_snapshot.unpaid_bills` (and `AMORTIZED` `amort_post_near_payoff_final`
/// interest split per #268/#283) after `build_forecast_and_summary` trims/caps due bills (`d <= snapshot`).
/// Leaves `payments_left` untouched to preserve #68.
pub(super) fn refresh_closing_handoff_after_forecast(
    ctx: &PostLoopContext<'_>,
    bills: &[ServicingBill],
    amort: &AmortClosingState,
    cls: &ClassifyBillsOutput,
    closing_snapshot: &mut ServicingOpeningState,
) {
    // The forecast changes the bills for the report; while principal or set-aside is owed,
    // the next run needs the pre-forecast bills (#292).
    if cls.is_paid_in_full || cls.remaining_principal > 0 || closing_snapshot.set_aside_cents > 0 {
        return;
    }
    let mut refreshed = build_closing_unpaid_bills(
        bills,
        ctx.bill_dates,
        ctx.snapshot,
        0,
        false,
        ctx.input.opening.as_ref(),
        ctx.bill_reopen_due_floor,
        ctx.input.delinquency_threshold_cents,
        ctx.input.delinquency_threshold_pct_bps,
        ctx.post_maturity_interest_cents,
        cls.last_bill_orig_total_due,
        cls.unpaid_fees_now,
        ctx.dated_fees,
    );
    // What the forecast adds to a bill of today is asked on the next bill from tomorrow, unless there is none (#292).
    let today = ctx.snapshot.to_iso();
    if bills.last().is_some_and(|b| b.due_date > today) {
        refreshed.retain_mut(|ub| match closing_snapshot.unpaid_bills.iter().find(|before| before.due_date == ub.due_date) {
            Some(before) if before.remaining_cents < ub.remaining_cents => {
                *ub = before.clone();
                true
            }
            before => before.is_some(),
        });
    }
    if refreshed != closing_snapshot.unpaid_bills {
        closing_snapshot.unpaid_bills = refreshed;
        if ctx.input.billing_model == BillingModel::Amortized {
            if let Some((np_d, _np_p, np_i)) = amort.amort_post_near_payoff_final {
                let (unpaid_int, stub, charged_through) = reconcile_amort_np_closing_interest(
                    &mut closing_snapshot.unpaid_bills,
                    np_d,
                    np_i,
                    ctx.closing_at_end_int,
                    cls.accrued_interest_to_snapshot_cents,
                    ctx.snapshot,
                );
                closing_snapshot.unpaid_interest_cents = unpaid_int;
                closing_snapshot.accrued_since_due_date_cents = stub;
                closing_snapshot.interest_charged_through = charged_through;
            }
        }
    }
}

pub(super) fn build_closing_handoff(
    ctx: &PostLoopContext<'_>,
    state: &mut PostLoopMut<'_>,
    dsi: &mut DsiClosingState,
    mob: &MobClosingState,
    amort: &AmortClosingState,
    cls: &ClassifyBillsOutput,
) -> Result<ServicingOpeningState, String> {
    // Build closing handoff snapshot in the exact `ServicingOpeningState` shape (#35, #52, #68, #69, #76)
    // Computed BEFORE any extra-principal future-bill trimming so `paymentsLeft` keeps all contractual periods (#68)!
    let mut closing_unpaid_bills: Vec<ServicingOpeningUnpaidBill> = if cls.is_paid_in_full {
        Vec::new()
    } else {
        build_closing_unpaid_bills(
            state.bills,
            ctx.bill_dates,
            ctx.snapshot,
            cls.remaining_principal.saturating_add(*state.set_aside_cents),
            ctx.input.billing_model == BillingModel::Amortized
                && (cls.remaining_principal > 0 || *state.set_aside_cents > 0),
            ctx.input.opening.as_ref(),
            ctx.bill_reopen_due_floor,
            ctx.input.delinquency_threshold_cents,
            ctx.input.delinquency_threshold_pct_bps,
            ctx.post_maturity_interest_cents,
            cls.last_bill_orig_total_due,
            0,
            ctx.dated_fees,
        )
    };

    // A skip that is agreed but not due yet travels in `pendingChanges`. The next `opening` has to start at its bill at the
    // latest: money paid ahead lies on the bills behind it, and those come back through `paidAheadCents` (#193).
    let skip_settled_by_np = |b: &ServicingBill| {
        amort.amort_post_near_payoff_final.is_some()
            && b.status == "PAID"
            && b.remaining_due_cents == 0
            && b.total_paid_cents > 0
    };
    let first_pending_skip: Option<usize> = ctx.parsed_changes
        .iter()
        .filter(|c| c.eff <= ctx.snapshot && !cls.is_paid_in_full && ctx.agreement_days.last().is_none_or(|&a| c.eff > a))
        .filter_map(|c| match c.change {
            ServicingChange::Skip { id, due_date, .. }
                if !state.warnings
                    .iter()
                    .any(|w| w.code == "SKIP_ALREADY_PAID" && w.id.as_deref() == Some(id.as_str())) =>
            {
                state.bills
                    .iter()
                    .zip(ctx.bill_dates.iter())
                    .position(|(b, &(_, d))| {
                        d > ctx.snapshot && b.due_date == *due_date && !skip_settled_by_np(b)
                    })
            }
            _ => None,
        })
        .min();
    let mob_assessed_cutoff = mob.mob_closing_last_assessed.unwrap_or(ctx.snapshot);
    let first_open_bill_idx: Option<usize> = if cls.is_paid_in_full {
        None
    } else if ctx.input.billing_model == BillingModel::MonthlyOnBalance {
        // Issue #69 Case 1 & #381 Point 3: NEVER advance `nextDueDate` past a bill whose monthly
        // interest hasn't been assessed yet, AND never re-include a bill already passed by
        // `mob_closing_next_bill_idx` just because its due date moved past `mob_assessed_cutoff`!
        state.bills
            .iter()
            .zip(ctx.bill_dates.iter())
            .enumerate()
            .position(|(i, (b, &(_, d)))| {
                d > ctx.snapshot
                    && ((i >= mob.mob_closing_next_bill_idx && d > mob_assessed_cutoff)
                        || b.remaining_due_cents > 0)
            })
            // What is still owed goes on the last bill during forecast; keep the next bill even if its
            // interest was charged early inside the window (#299).
            .or_else(|| {
                (cls.remaining_principal > 0 || *state.set_aside_cents > 0)
                    .then(|| ctx.bill_dates.iter().position(|&(_, d)| d > ctx.snapshot))
                    .flatten()
            })
    } else {
        // Prefer the first unpaid future bill; if all future bills are $0 (e.g. termMonths: 24, #68), keep first d > snapshot!
        state.bills
            .iter()
            .zip(ctx.bill_dates.iter())
            .position(|(b, &(_, d))| d > ctx.snapshot && b.remaining_due_cents > 0)
            .or_else(|| {
                state.bills
                    .iter()
                    .zip(ctx.bill_dates.iter())
                    .position(|(_, &(_, d))| d > ctx.snapshot)
            })
    };
    let first_future_bill_idx = match (first_open_bill_idx, first_pending_skip) {
        (Some(open), Some(skip)) => Some(open.min(skip)),
        (open, _) => open,
    };

    // Issue #69 Case 4: When stopped after the last bill (`first_future_bill_idx.is_none()`),
    // emit `nextDueDate: ""` and `paymentsLeft: 0` instead of repeating a past due date!
    let closing_next_due = first_future_bill_idx
        .map(|idx| state.bills[idx].due_date.clone())
        .unwrap_or_default();
    let mut closing_payments_left = if cls.is_paid_in_full {
        0u32
    } else if let Some(fi) = first_future_bill_idx {
        (state.bills.len().saturating_sub(fi)) as u32
    } else {
        0u32
    };
    // Issue #269: When an `AMORTIZED` near-payoff already collapsed the remaining balance below
    // a single regular payment, omit phantom `$0.00` trailing bills so resumed post-maturity
    // accrual matches the uninterrupted loan continuously past `nextDueDate`.
    if ctx.input.billing_model == BillingModel::Amortized
        && first_future_bill_idx.is_some()
        && first_pending_skip.is_none()
        && closing_payments_left > 1
        && ctx.closing_regular_pmt > 0
    {
        if let Some((_, np_p, np_i)) = amort.amort_post_near_payoff_final {
            if np_p.saturating_add(np_i) < ctx.closing_regular_pmt {
                closing_payments_left = 1;
            }
        }
    }
    // After a payoff that was reopened, the payoff's money lies on the bill of its own month:
    // that isn't paid ahead. What the lender kept covers the next bills without lying on them (#153, #291): that is.
    let closing_paid_ahead = if cls.is_paid_in_full {
        0
    } else if let Some(fi) = first_future_bill_idx {
        state.bills[fi..]
            .iter()
            .map(|b| {
                b.total_paid_cents
                    .saturating_sub(b.reopened.map_or(0, |r| r.settled_cents))
            })
            .fold(0i64, i64::saturating_add)
            .max(0)
    } else {
        0
    };
    let reopened_bill = |fi: usize| {
        state.bills[fi]
            .reopened
            .filter(|r| r.shown_opening_cents == state.bills[fi].opening_balance_cents)
    };
    let plan_opening = |fi: usize| {
        reopened_bill(fi).map_or(state.bills[fi].opening_balance_cents, |r| r.opening_balance_cents)
    };

    // Issue #69 Case 5 & 6: Preserve active contract rate, permanent rate, temporary rate expiry, and suspension!
    let (snap_contract_rate_m, snap_temp_until, _, _) = ctx.rate_timeline.contract_rate_at(ctx.snapshot);
    let (_, snap_perm_rate_m, _) = ctx.rate_timeline.permanent_rate_at(ctx.snapshot);
    let closing_current_rate_pct = Some((snap_contract_rate_m as f64) / 10_000.0);
    let closing_perm_rate_pct = Some((snap_perm_rate_m as f64) / 10_000.0);
    let closing_temp_until = snap_temp_until.map(|d| d.to_iso());
    let closing_accrual_suspended = ctx.accrual_suspended_as_of_snapshot;

    // Issue #69 Case 7: Preserve ICMA due day and current period start / anchor day across handoffs!
    let (closing_due_day, closing_current_period_start, closing_current_period_anchor_day) =
        if let Some(fi) = first_future_bill_idx {
            let cur_anc = ctx.period_anchor_days.get(fi).copied().unwrap_or(ctx.effective_first_anchor);
            let next_anc = ((fi + 1)..ctx.period_anchor_days.len())
                .find(|&k| !ctx.overridden_bill_dates.contains(&ctx.bill_dates[k].1))
                .map(|k| ctx.period_anchor_days[k])
                .unwrap_or(ctx.post_last_bill_anchor);
            (
                Some(next_anc),
                Some(state.bills[fi].period_start.clone()),
                Some(cur_anc),
            )
        } else {
            let last_start = if cls.is_paid_in_full {
                None
            } else {
                ctx.active_due_dates
                    .last()
                    .filter(|&&d| d <= ctx.snapshot)
                    .map(|d| d.to_iso())
                    .or_else(|| Some(ctx.schedule_start.to_iso()))
            };
            (Some(ctx.post_last_bill_anchor), last_start, Some(ctx.post_last_bill_anchor))
        };

    // Balance changes that already happened inside the open month, up to the snapshot. One on the due date that starts it counts here too (#145, #168).
    let closing_advances_this_period = |fi: usize| -> i64 {
        let Some(ps) = Ymd::parse(&state.bills[fi].period_start) else {
            return 0;
        };
        // #194: A bill rebuilt after an advance already carries that advance in its opening balance.
        let mod_src = if ctx.live_recalc_occurred {
            ctx.bal_mods_as_of_snapshot
        } else {
            ctx.bal_mods
        };
        let in_period: Vec<(Ymd, i64)> = mod_src
            .iter()
            .copied()
            .filter(|&(d, _)| d >= ps && d < ctx.bill_dates[fi].1)
            .collect();
        split_period_mods(&in_period, state.bills[fi].balance_mod_cents)
            .1
            .iter()
            .filter(|&&(d, _)| d <= ctx.snapshot)
            .map(|&(_, a)| a)
            .fold(0i64, i64::saturating_add)
    };
    // Issue #69 Case 3, #168, #193, #269: Preserve contractual scheduled balance for future bills across all 3 models!
    // After an `AMORTIZED` near-payoff (`amort_post_near_payoff_final`), emit `None` so `setup.rs` uses actual
    // remaining principal instead of the stale pre-payment scheduled opening balance (#269).
    let closing_scheduled_principal_cents = if ctx.input.billing_model == BillingModel::Amortized && !cls.is_paid_in_full {
        if amort.amort_post_near_payoff_final.is_some()
            && first_future_bill_idx.is_none_or(|fi| reopened_bill(fi).is_none())
        {
            None
        } else {
            first_future_bill_idx.map(|fi| {
                // Interest-only bills follow the principal that is owed. The plan's balance stands on the first bill after them.
                let after_io = (fi..state.bills.len())
                    .find(|&i| !ctx.is_io_bill.get(i).copied().unwrap_or(false))
                    .filter(|&i| i > fi);
                match after_io {
                    Some(i) => state.bills[i].opening_balance_cents.max(0),
                    None => plan_opening(fi)
                        .saturating_add(closing_advances_this_period(fi))
                        .max(0),
                }
            })
        }
    } else if !cls.is_paid_in_full {
        let unpaid_bills_prin_sum: i64 = closing_unpaid_bills
            .iter()
            .map(|b| match (b.remaining_principal_cents, b.remaining_interest_cents) {
                (Some(rp), _) => rp,
                (None, Some(ri)) => (b.remaining_cents - ri).max(0),
                (None, None) => b.remaining_cents,
            })
            .fold(0i64, i64::saturating_add);
        let default_sched_prin = (cls.remaining_principal - unpaid_bills_prin_sum).max(0);
        first_future_bill_idx.and_then(|fi| {
            // `MONTHLY_ON_BALANCE`, as above: the plan's balance stands on the first bill after the interest-only ones.
            let after_io = (fi..state.bills.len())
                .find(|&i| !ctx.is_io_bill.get(i).copied().unwrap_or(false))
                .filter(|&i| i > fi && ctx.input.billing_model == BillingModel::MonthlyOnBalance);
            let mut plan = match after_io {
                Some(i) => state.bills[i].opening_balance_cents.max(0),
                None => plan_opening(fi)
                    .saturating_add(closing_advances_this_period(fi))
                    .max(0),
            };
            if closing_paid_ahead > 0 && ctx.skipped_set.contains(&state.bills[fi].bill_no) {
                if let Some(fi2) = ((fi + 1)..state.bills.len())
                    .find(|&j| !ctx.skipped_set.contains(&state.bills[j].bill_no))
                {
                    plan = plan.max(plan_opening(fi2).max(0));
                }
            }
            (plan != default_sched_prin).then_some(plan)
        })
    } else {
        None
    };
    let closing_current_period_annual_rate_pct = match mob.mob_closing_last_assessed {
        Some(from)
            if ctx.input.billing_model == BillingModel::MonthlyOnBalance
                && !cls.is_paid_in_full
                && from < ctx.snapshot
                && !ctx.input.partial_months.period_length_is_by_days() =>
        {
            let own_rate_m = ctx.rate_timeline.contract_rate_at(from).0;
            (own_rate_m != snap_perm_rate_m).then_some((own_rate_m as f64) / 10_000.0)
        }
        _ => None,
    };
    // Interest that starts again on the snapshot day: nothing was earned in the open month before it (#168).
    // Guarded by `!accrual_suspended_as_of_snapshot` so a same-day resume+suspend does not emit a false split.
    let restarts_today = !cls.is_paid_in_full
        && !ctx.accrual_suspended_as_of_snapshot
        && cls.accrued_interest_to_snapshot_cents == 0
        && ctx.parsed_changes
            .iter()
            .any(|c| c.eff == ctx.snapshot && matches!(c.change, ServicingChange::AccrualResume { .. }));
    // With an `AT_END` skip of the open month that interest waits for the end already. The next `opening` moves it there itself, so
    // it travels as this month's interest: otherwise a customer who also owes older interest would have it moved twice (#193).
    let open_month_waits = ctx.at_end_skip_intervals
        .iter()
        .any(|&(a, b)| a <= ctx.snapshot && ctx.snapshot < b);
    // #365: A loan that was taken over in this same month: the lines of this run start at `opening.asOf`, the month before that is in
    // the opening. A month that is waived has no interest of its own.
    let open_month_waived = ctx.waived_skip_intervals
        .iter()
        .any(|&(a, b)| a <= ctx.snapshot && ctx.snapshot < b);
    let taken_over_in = |ps: Ymd| ctx.opening_parsed.as_ref().filter(|po| ps < po.as_of && !open_month_waived);
    let mut closing_current_period_paid_interest_cents = None;
    let mut closing_current_period_unpaid_interest_cents = first_future_bill_idx
        .filter(|_| ctx.input.billing_model == BillingModel::DailySimpleInterest && !cls.is_paid_in_full)
        .and_then(|fi| Ymd::parse(&state.bills[fi].period_start))
        .filter(|&ps| ps < ctx.snapshot)
        .map(|ps| {
            let (unpaid_then, paid_then) = taken_over_in(ps).map_or((0, 0), |po| {
                (
                    po.op.current_period_unpaid_interest_cents.unwrap_or(0),
                    po.op.current_period_paid_interest_cents.unwrap_or(0),
                )
            });
            let own = state.accrual_lines
                .iter()
                .filter_map(|l| {
                    let from_d = Ymd::parse(&l.from_date)?;
                    let to_d = Ymd::parse(&l.to_date)?;
                    if from_d >= ps {
                        Some(l.interest_cents)
                    } else if to_d > ps {
                        // #204 #1: Include the `[ps, to_d]` portion of a straddling accrual line
                        // (e.g. a paid-ahead IO stretch spanning a due date without a payment on `ps`).
                        let pre_int = accrue_across_rates_and_anchors(
                            l.principal_cents,
                            from_d,
                            ps,
                            ctx.effective_base_rate_m,
                            ctx.rate_overrides_m,
                            ctx.input.convention,
                            ctx.input.rounding_mode,
                            ctx.effective_anchor_opt,
                            ctx.anchor_schedule,
                            ctx.ppy_u32,
                            None,
                            None,
                        )
                        .ok()
                        .map(|(v, _)| v)?;
                        Some((l.interest_cents - pre_int).max(0))
                    } else {
                        None
                    }
                })
                .fold(unpaid_then, i64::saturating_add);
            if open_month_waits {
                let own = own.min(*state.closing_at_end_int_for_snap);
                *state.closing_at_end_int_for_snap = state.closing_at_end_int_for_snap.saturating_sub(own);
                dsi.dsi_closing_unpaid_interest = dsi.dsi_closing_unpaid_interest.saturating_add(own);
                own
            } else {
                // #204 #4: Negative interest adjustments (credits) must not mask current-period accrued interest.
                let still_open = own.min(
                    dsi.dsi_closing_unpaid_interest
                        .saturating_add(ctx.closing_next_bill_paid_int)
                        .saturating_add(dsi.dsi_neg_int_adj_credits),
                );
                let paid_since: i64 = state
                    .deposit_traces
                    .iter()
                    .filter(|t| t.applied_as_of_snapshot && Ymd::parse(&t.effective_date).is_some_and(|d| d > ps))
                    .map(|t| t.allocated_interest_cents.max(0))
                    .fold(0i64, i64::saturating_add);
                closing_current_period_paid_interest_cents = Some(
                    own.saturating_sub(still_open.max(0))
                        .min(paid_since)
                        .max(0)
                        .saturating_add(paid_then),
                )
                .filter(|&paid| paid > 0 && !open_month_waived);
                still_open
            }
        })
        .filter(|&own| own > 0);
    // `MONTHLY_ON_BALANCE` (#378): a payment ahead of the due date was charged the interest of the whole month.
    // It pays the oldest interest first, so what is unpaid belongs to this month. Exclude `open_month_waits`
    // so already-deferred AT_END interest is not mislabeled as paid interest across double hand-overs.
    if ctx.input.billing_model == BillingModel::MonthlyOnBalance
        && !cls.is_paid_in_full
        && !open_month_waived
        && !open_month_waits
    {
        if let Some((fi, ps)) =
            first_future_bill_idx.and_then(|fi| Some((fi, Ymd::parse(&state.bills[fi].period_start)?)))
        {
            let charged_then = taken_over_in(ps).map_or(0, |po| {
                po.op
                    .current_period_paid_interest_cents
                    .unwrap_or(0)
                    .max(0)
                    .saturating_add(po.op.current_period_unpaid_interest_cents.unwrap_or(0).max(0))
            });
            let charged = mob
                .mob_closing_charged_early
                .iter()
                .filter(|early| early.0 == fi)
                .map(|early| early.1.max(0))
                .fold(charged_then, i64::saturating_add);
            let unpaid = charged.min(mob.mob_closing_billed_unpaid_interest.max(0));
            closing_current_period_paid_interest_cents =
                Some(charged.saturating_sub(unpaid)).filter(|&paid| paid > 0);
            closing_current_period_unpaid_interest_cents =
                Some(unpaid).filter(|&unpaid| unpaid > 0);
        }
    }
    let closing_current_period_scheduled_interest_cents =
        if ctx.input.billing_model == BillingModel::Amortized && !cls.is_paid_in_full {
            first_future_bill_idx.and_then(|fi| {
                if ctx.is_io_bill.get(fi).copied().unwrap_or(false) {
                    return None;
                }
                let due_fi = ctx.bill_dates[fi].1;
                let pa = match reopened_bill(fi) {
                    Some(r) => r.interest_cents,
                    None if amort.amort_post_near_payoff_final.is_some() => return None,
                    None => ctx.bill_period_accrued_by_due.get(&due_fi).copied()?,
                };
                let ps_fi = Ymd::parse(&state.bills[fi].period_start)?;
                let anc_opt = if ctx.use_anchor_for_conv {
                    ctx.period_anchor_days.get(fi).copied()
                } else {
                    None
                };
                let flat_unsplit = accrue_across_rates_exact(
                    plan_opening(fi)
                        .saturating_add(closing_advances_this_period(fi))
                        .max(0),
                    ps_fi,
                    due_fi,
                    snap_contract_rate_m,
                    &[],
                    ctx.input.convention,
                    ctx.input.rounding_mode,
                    anc_opt,
                    ctx.ppy_u32,
                    None,
                    None,
                )
                .ok()
                .map(|(v, _)| v)?;
                (pa != flat_unsplit).then_some(pa)
            })
        } else if !cls.is_paid_in_full {
            first_future_bill_idx.and_then(|fi| {
                if fi + 1 >= state.bills.len() || ctx.is_io_bill.get(fi).copied().unwrap_or(false) {
                    return None;
                }
                let due_fi = ctx.bill_dates[fi].1;
                let ps_fi = Ymd::parse(&state.bills[fi].period_start)?;
                let plan = closing_scheduled_principal_cents.unwrap_or_else(|| {
                    plan_opening(fi)
                        .saturating_add(closing_advances_this_period(fi))
                        .max(0)
                });
                let freq_fi = ctx.period_freqs
                    .get(fi)
                    .copied()
                    .unwrap_or(ctx.active_freq);
                let ppy_fi = freq_fi.periods_per_year_u32();
                let anc_fi = ctx.period_anchor_days.get(fi).copied().unwrap_or(ctx.effective_first_anchor);
                let default_int = if ctx.input.billing_model == BillingModel::MonthlyOnBalance
                    && !ctx.input.partial_months.period_length_is_by_days()
                    && freq_fi.is_whole_period(
                        ps_fi,
                        due_fi,
                        anc_fi,
                        ctx.period_sm_pairs.get(fi).copied().unwrap_or(ctx.active_sm_pair),
                    )
                {
                    let num = (plan as i128).checked_mul(snap_contract_rate_m as i128)?;
                    let den = (ppy_fi as i128) * 1_000_000i128;
                    i128_to_i64_checked(
                        round_rational(num, den, ctx.input.rounding_mode),
                        "closingCurSchedInt",
                    )
                    .ok()?
                } else {
                    let anc_opt = if ctx.input.convention == DayCountConvention::ActualActualIcma {
                        Some(encode_icma_anchor(anc_fi, is_364_freq(freq_fi)))
                    } else if ctx.use_anchor_for_conv {
                        Some(anc_fi)
                    } else {
                        None
                    };
                    accrue_across_rates_exact(
                        plan,
                        ps_fi,
                        due_fi,
                        snap_contract_rate_m,
                        &[],
                        ctx.input.convention,
                        ctx.input.rounding_mode,
                        anc_opt,
                        ppy_fi,
                        None,
                        None,
                    )
                    .ok()
                    .map(|(v, _)| v)?
                };
                let target_i = if let Some(r) = reopened_bill(fi).filter(|r| r.settled_cents != 0) {
                    r.interest_cents
                } else if ctx.skipped_set.contains(&state.bills[fi].bill_no) {
                    ctx.bill_period_accrued_by_due.get(&due_fi).copied()?
                } else if state.bills[fi].scheduled_interest_cents >= *state.closing_next_bill_int {
                    state.bills[fi].scheduled_interest_cents - *state.closing_next_bill_int
                } else {
                    return None;
                };
                let has_mob_split =
                    ctx.input.billing_model == BillingModel::MonthlyOnBalance && mob.mob_closing_split.is_some();
                (target_i != default_int || has_mob_split).then_some(target_i)
            })
        } else {
            None
        };

    let mut closing_added_interest_cents: Option<i64> = None;
    let (closing_principal, closing_unpaid_int, closing_accrued_stub, closing_charged_through) = if cls.is_paid_in_full {
        (0, 0, 0, Some(ctx.snapshot.to_iso()))
    } else {
        match ctx.input.billing_model {
            BillingModel::DailySimpleInterest => (
                cls.remaining_principal,
                dsi.dsi_closing_unpaid_interest,
                0,
                Some(ctx.snapshot.to_iso()),
            ),
            BillingModel::MonthlyOnBalance => (
                cls.remaining_principal,
                mob.mob_closing_billed_unpaid_interest,
                mob.mob_closing_stub_interest,
                mob.mob_closing_last_assessed.map(|d| d.to_iso()),
            ),
            BillingModel::Amortized => {
                if let Some((np_d, np_p, np_i)) = amort.amort_post_near_payoff_final {
                    *state.closing_at_end_int_for_snap = ctx.closing_at_end_int;
                    // Issue #268 & #283: Exclude unpaid interest already carried in `closing_unpaid_bills`
                    // (and trim over-listed bill interest when needed) so `opening` never double-counts.
                    let (unpaid_int, stub, charged_through) = reconcile_amort_np_closing_interest(
                        &mut closing_unpaid_bills,
                        np_d,
                        np_i,
                        ctx.closing_at_end_int,
                        cls.accrued_interest_to_snapshot_cents,
                        ctx.snapshot,
                    );
                    (np_p, unpaid_int, stub, charged_through)
                } else {
                    // Issue #69 Case 2 & #117: Do NOT include unpaid interest already inside `closing_unpaid_bills`
                    // (otherwise `opening` charges that interest twice!). Carry `NEXT_PAYMENTS` deferred interest in
                    // `unpaidInterestCents`, `NEXT_BILL` in `nextBillDeferredInterestCents`, and `AT_END` in
                    // `atEndDeferredInterestCents`.
                    // The next `opening` pays the bills from `first_future_bill_idx` on again with `paidAheadCents`, so what waits
                    // for them is carried in full. What the bills before it asked for is paid (#193).
                    let last_billed_idx = match first_future_bill_idx {
                        Some(fi) => fi.checked_sub(1),
                        None => ctx.bill_dates.len().checked_sub(1),
                    };
                    let mut def_np = last_billed_idx.map_or(ctx.opening_deferred_int, |li| {
                        ctx.deferred_carried_after.get(li).copied().unwrap_or(0)
                    });
                    let mut def_nb = last_billed_idx.map_or(ctx.opening_next_bill_int, |li| {
                        ctx.next_bill_carried_after.get(li).copied().unwrap_or(0)
                    });
                    let mut def_ae = last_billed_idx.map_or(ctx.opening_at_end_int, |li| {
                        ctx.at_end_carried_after.get(li).copied().unwrap_or(0)
                    });
                    let mut future_prepaid_int: i64 = amort.amort_io_overpaid_credit_final;
                    for bucket in [&mut def_np, &mut def_nb, &mut def_ae] {
                        if *bucket > 0 && future_prepaid_int > 0 {
                            let off = (*bucket).min(future_prepaid_int);
                            *bucket -= off;
                            future_prepaid_int -= off;
                        }
                    }
                    let open_int_for_billed =
                        if closing_payments_left > 0 && amort.amort_opening_int_remaining > 0 {
                            closing_added_interest_cents = Some(amort.amort_opening_int_remaining);
                            0i64
                        } else {
                            amort.amort_opening_int_remaining
                        };
                    let mut billed_unpaid_int = checked_add_i64(
                        open_int_for_billed,
                        def_np,
                        "closingBilledInt",
                    )?;
                    billed_unpaid_int = checked_sub_i64(
                        billed_unpaid_int,
                        amort.amort_unapplied_int_credit_final,
                        "closingBilledInt",
                    )?;
                    *state.closing_next_bill_int = def_nb;
                    *state.closing_at_end_int_for_snap = checked_add_i64(
                        def_ae,
                        amort.amort_fee_pushed_int_final,
                        "closingAtEndFeePushedInt",
                    )?;
                    // Issue #69 Case 3: `interestChargedThrough` for AMORTIZED is the `period_start` of the
                    // first future bill (or last bill due date if stopped past maturity), never advancing past
                    // a partially paid future bill so its scheduled interest builds identically on handoff!
                    let last_charged_due = if let Some(fi) = first_future_bill_idx {
                        Ymd::parse(&state.bills[fi].period_start)
                            .or_else(|| if fi > 0 { Some(ctx.bill_dates[fi - 1].1) } else { None })
                            .or(ctx.opening_charged_through)
                            .unwrap_or(ctx.schedule_start)
                    } else {
                        ctx.bill_dates
                            .last()
                            .map(|&(_, d)| d)
                            .or(ctx.opening_charged_through)
                            .unwrap_or(ctx.schedule_start)
                    };
                    let unpaid_bills_int_sum: i64 = closing_unpaid_bills
                        .iter()
                        .map(|ub| ub.remaining_interest_cents.unwrap_or(0))
                        .sum();
                    let stub_only = amort.amort_closing_stub_earned.unwrap_or_else(|| {
                        (cls.accrued_interest_to_snapshot_cents
                            - billed_unpaid_int.max(0)
                            - closing_added_interest_cents.unwrap_or(0)
                            - unpaid_bills_int_sum
                            - def_nb
                            - *state.closing_at_end_int_for_snap)
                            .max(0)
                    });
                    (
                        // An interest-only bill that went down gave its money to the principal of a later bill.
                        // The loan's own principal doesn't have it yet, so it comes off here.
                        (cls.amort_ledger_principal_for_handoff - future_prepaid_int).max(0),
                        billed_unpaid_int,
                        stub_only,
                        Some(last_charged_due.to_iso()),
                    )
                }
            }
        }
    };

    // What interest-only bills gave back is off the principal handed over, so the unpaid bills can't list it either (#270).
    if ctx.input.billing_model == BillingModel::Amortized
        && !cls.is_paid_in_full
        && amort.amort_io_overpaid_credit_final > 0
    {
        let mut budget = closing_principal.saturating_add(*state.set_aside_cents).max(0);
        for ub in closing_unpaid_bills.iter_mut() {
            if let Some(p) = ub.remaining_principal_cents.as_mut() {
                *p = (*p).min(budget);
                budget -= *p;
            }
        }
    }

    let closing_io_left = if cls.is_paid_in_full || closing_principal == 0 || closing_payments_left <= 1 {
        0u32
    } else if let Some(fi) = first_future_bill_idx {
        let raw = ctx.is_io_bill.get(fi..).map(|sl| sl.iter().filter(|&&b| b).count() as u32).unwrap_or(0);
        raw.min(closing_payments_left.saturating_sub(1))
    } else {
        0u32
    };
    let closing_due_days = if ctx.active_freq == PaymentFrequency::SemiMonthly {
        Some(ctx.active_sm_pair)
    } else {
        None
    };

    // #168 Case 8: Carry all fully-paid future AMORTIZED bills across handoffs (including double handoffs).
    let closing_prepaid_future_periods: Vec<ServicingOpeningPrepaidPeriod> =
        if ctx.input.billing_model == BillingModel::Amortized && !cls.is_paid_in_full {
            // Interest of a skipped month that bill `i` asked for on top of its own. It's earned, so it's no prepaid interest (#193).
            let waited = |i: usize| -> i64 {
                let after = |v: &[i64], opening: i64, i: Option<usize>| {
                    i.map_or(opening, |i| v.get(i).copied().unwrap_or(0))
                };
                let left = |i: Option<usize>| {
                    after(ctx.deferred_carried_after, ctx.opening_deferred_int, i)
                        .saturating_add(after(ctx.next_bill_carried_after, ctx.opening_next_bill_int, i))
                        .saturating_add(after(ctx.at_end_carried_after, ctx.opening_at_end_int, i))
                };
                left(i.checked_sub(1)).saturating_sub(left(Some(i))).max(0)
            };
            let mut list: Vec<ServicingOpeningPrepaidPeriod> = state.bills
                .iter()
                .zip(ctx.bill_dates.iter())
                .enumerate()
                .take(first_future_bill_idx.unwrap_or(state.bills.len()))
                .filter(|(_, (b, &(_, d)))| {
                    d > ctx.snapshot && b.remaining_due_cents == 0 && b.paid_interest_cents > 0
                })
                .map(|(i, (b, _))| ServicingOpeningPrepaidPeriod {
                    period_start: b.period_start.clone(),
                    due_date: b.due_date.clone(),
                    opening_balance_cents: b.opening_balance_cents,
                    paid_interest_cents: b.paid_interest_cents.saturating_sub(waited(i)).max(0),
                    charged_on: None,
                    interest_only: ctx.is_io_bill.get(i).copied().unwrap_or(false),
                })
                .collect();
            // #373 & #381 Point 4: Carry prepaid periods from an earlier hand-over on their current
            // due dates, interest, and interest-only flag.
            for (k, &(period_start, due, opening_balance_cents, paid_interest_cents)) in
                ctx.opening_prepaid_periods.iter().enumerate()
            {
                let due_iso = due.to_iso();
                if due > ctx.snapshot && paid_interest_cents > 0 && !list.iter().any(|x| x.due_date == due_iso) {
                    list.push(ServicingOpeningPrepaidPeriod {
                        period_start: period_start.to_iso(),
                        due_date: due_iso,
                        opening_balance_cents,
                        paid_interest_cents,
                        charged_on: None,
                        interest_only: ctx.opening_prepaid_io.get(k).copied().unwrap_or(false),
                    });
                }
            }
            list.sort_by(|a, b| a.due_date.cmp(&b.due_date));
            list
        } else if ctx.input.billing_model == BillingModel::MonthlyOnBalance && !cls.is_paid_in_full {
            mob.mob_closing_charged_ahead.clone()
        } else {
            Vec::new()
        };

    let mob_forced_open_split = mob.mob_closing_last_assessed.filter(|&la| {
        la <= ctx.snapshot
            && first_future_bill_idx.is_some_and(|fi| ctx.mob_forced_by_days.contains(&state.bills[fi].bill_no))
    });
    let closing_current_period_payment_frequency = if !cls.is_paid_in_full {
        first_future_bill_idx.and_then(|fi| {
            let pf = ctx.period_freqs.get(fi).copied()?;
            (pf != ctx.active_freq).then_some(pf)
        })
    } else {
        None
    };
    // Issue #271: Preserve 30/360 US 31st-day clamping flag when a mid-life `MODIFY` or schedule
    // transition inherits a different clamp rule than the default computed from the handoff dates.
    let closing_current_period_clamp_31st = if !cls.is_paid_in_full
        && ctx.input.convention == DayCountConvention::Thirty360Us
    {
        if let (Some(fi), Some(ps_fi)) = (
            first_future_bill_idx,
            closing_current_period_start.as_deref().and_then(Ymd::parse),
        ) {
            let due_fi = ctx.bill_dates[fi].1;
            let active_code = ctx
                .anchor_schedule
                .iter()
                .rev()
                .find(|&&(d, _)| d <= ps_fi)
                .map(|&(_, code)| code);
            let cur_anc = closing_current_period_anchor_day
                .or(closing_due_day)
                .unwrap_or(due_fi.day);
            let default_clamp = us30_period_clamps_31st(ps_fi, Some(due_fi), cur_anc);
            active_code
                .map(|code| decode_us30_anchor(code).1)
                .filter(|&actual_clamp| actual_clamp != default_clamp)
        } else {
            None
        }
    } else {
        None
    };

    // Self-discovered (SEED=2026122903 Law 2): When MOB hands over while accrual is suspended
    // with accrued interest already earned earlier in the open period (e.g., MODIFY then
    // ACCRUAL_SUSPEND on/before snapshot), anchor the split at `snapshot` with `closing_accrued_stub`
    // so `rate_timeline.rs` starts suspension at `snapshot` rather than wiping pre-suspension days.
    let mob_suspended_split = (ctx.input.billing_model == BillingModel::MonthlyOnBalance
        && !cls.is_paid_in_full
        && closing_accrual_suspended
        && closing_accrued_stub > 0
        && mob.mob_closing_split.is_none_or(|(d, _, _)| d < ctx.snapshot))
    .then_some((ctx.snapshot, closing_accrued_stub));

    // The refund of the origination fee goes by the whole loan: its first day and the due dates before the next one come along.
    let fee_rebate_open = !cls.is_paid_in_full
        && ctx.input.origination_fee_cents > 0
        && ctx.input.origination_fee_rebate_method != OriginationFeeRebateMethod::None;
    let (signed_start_date, earlier_due_dates) = if fee_rebate_open {
        let (first, all) = whole_loan_dates(ctx.input, ctx.start, ctx.bill_dates.iter().map(|&(_, d)| d));
        let next = Ymd::parse(&closing_next_due);
        let earlier = all.into_iter().filter(|&d| next.is_none_or(|n| d < n));
        (Some(first.to_iso()), earlier.map(|d| d.to_iso()).collect())
    } else {
        (None, Vec::new())
    };
    // A payment that is still held is in none of the amounts.
    let is_held = |d: &&ServicingDeposit| {
        state.deposit_traces.iter().any(|t| t.deposit_id == d.id && t.held_until_due_date.is_some())
    };
    let held_payments: Vec<ServicingDeposit> = ctx.input.deposits.iter().filter(is_held).cloned().collect();

    let has_active_scra_rate = ctx.parsed_changes.iter().any(|pc| {
        pc.eff <= ctx.snapshot
            && matches!(
                pc.change,
                ServicingChange::Rate {
                    payment: RateChangePaymentRule::ReduceByInterestSaved,
                    until,
                    ..
                } if until
                    .as_deref()
                    .and_then(Ymd::parse)
                    .is_none_or(|u| u > ctx.snapshot)
            )
    });
    let (closing_current_period_payment_cents, closing_current_period_payment_count) =
        if !cls.is_paid_in_full && ctx.closing_regular_pmt > 0 && !has_active_scra_rate {
            first_future_bill_idx
                .and_then(|fi| {
                    let b = state.bills.get(fi)?;
                    if fi + 1 >= state.bills.len()
                        || b.reopened.is_some()
                        || ctx.is_io_bill.get(fi).copied().unwrap_or(false)
                        || ctx.skipped_set.contains(&b.bill_no)
                        || b.closing_balance_cents <= ctx.balloon_cents
                    {
                        return None;
                    }
                    let inst_base = b
                        .scheduled_interest_cents
                        .saturating_add(b.scheduled_principal_cents)
                        .saturating_sub(*state.closing_next_bill_int)
                        .max(0);
                    if inst_base <= 0 || inst_base == ctx.closing_regular_pmt {
                        return None;
                    }
                    let mut count = 1usize;
                    for k in (fi + 1)..state.bills.len() {
                        if k + 1 >= state.bills.len() {
                            break;
                        }
                        let bk = &state.bills[k];
                        if bk.reopened.is_some()
                            || ctx.is_io_bill.get(k).copied().unwrap_or(false)
                            || ctx.skipped_set.contains(&bk.bill_no)
                            || bk.closing_balance_cents <= ctx.balloon_cents
                        {
                            break;
                        }
                        let kb = bk
                            .scheduled_interest_cents
                            .saturating_add(bk.scheduled_principal_cents)
                            .max(0);
                        if kb == inst_base {
                            count += 1;
                        } else {
                            break;
                        }
                    }
                    Some((Some(inst_base), (count > 1).then_some(count as u32)))
                })
                .unwrap_or((None, None))
        } else {
            (None, None)
        };
    let closing_delinquency_paid_ahead_cents = if !cls.is_paid_in_full {
        match (ctx.input.delinquency_threshold_pct_bps, first_future_bill_idx) {
            (Some(pct_bps), Some(fi)) => {
                let pct_rem = pct_rule_status_remaining(
                    state.bills,
                    pct_bps,
                    ctx.input.opening.as_ref(),
                    ctx.post_maturity_interest_cents.max(0),
                    cls.last_bill_orig_total_due,
                );
                let mut ahead = 0i64;
                for (i, b) in state.bills.iter().enumerate().skip(fi) {
                    let full = b.total_due_cents.max(0);
                    let cash_rem = b.remaining_due_cents.max(0);
                    let non_slice = full.saturating_sub(cash_rem);
                    let tol = bill_delinquency_limit_cents(0, Some(pct_bps), full);
                    let base_init = if non_slice > 0 && cash_rem <= tol {
                        0
                    } else {
                        cash_rem
                    };
                    ahead = ahead.saturating_add(
                        base_init
                            .saturating_sub(pct_rem.get(i).copied().unwrap_or(cash_rem).max(0))
                            .max(0),
                    );
                }
                (ahead > 0).then_some(ahead)
            }
            _ => None,
        }
    } else {
        None
    };

    let closing_snapshot = ServicingOpeningState {
        without_late_fees: None,
        current_period_payment_cents: closing_current_period_payment_cents,
        current_period_payment_count: closing_current_period_payment_count,
        delinquency_paid_ahead_cents: closing_delinquency_paid_ahead_cents,
        held_payments,
        signed_start_date,
        earlier_due_dates,
        as_of: ctx.snapshot.to_iso(),
        principal_cents: closing_principal,
        unpaid_interest_cents: closing_unpaid_int,
        accrued_since_due_date_cents: closing_accrued_stub,
        interest_charged_through: closing_charged_through,
        paid_ahead_cents: closing_paid_ahead,
        unallocated_overpayment_cents: (*state.total_overpayment_cents).max(0),
        unpaid_fees_cents: cls.unpaid_fees_now,
        unpaid_bills: closing_unpaid_bills,
        next_due_date: closing_next_due,
        payments_left: closing_payments_left,
        current_annual_rate_pct: closing_current_rate_pct,
        permanent_annual_rate_pct: closing_perm_rate_pct,
        temporary_rate_until: closing_temp_until,
        accrual_suspended: closing_accrual_suspended,
        due_day: closing_due_day,
        current_period_start: closing_current_period_start.clone(),
        current_period_anchor_day: closing_current_period_anchor_day,
        current_period_clamp_31st: closing_current_period_clamp_31st,
        scheduled_principal_cents: closing_scheduled_principal_cents,
        accrual_carry_exact_num: dsi.dsi_closing_carry.map(|c| c.rem_num.to_string()),
        accrual_carry_exact_den: dsi.dsi_closing_carry.map(|c| c.rem_den.to_string()),
        accrual_carry_booked_cents: dsi.dsi_closing_carry.map(|c| c.booked_cents).unwrap_or(0),
        interest_only_periods_left: if closing_io_left > 0 { Some(closing_io_left) } else { None },
        due_days: closing_due_days,
        set_aside_cents: if cls.is_paid_in_full { 0 } else { *state.set_aside_cents },
        next_bill_deferred_interest_cents: if cls.is_paid_in_full { 0 } else { *state.closing_next_bill_int },
        at_end_deferred_interest_cents: if cls.is_paid_in_full { 0 } else { *state.closing_at_end_int_for_snap },
        current_period_split_date: if cls.is_paid_in_full {
            None
        } else {
            match ctx.input.billing_model {
                BillingModel::MonthlyOnBalance => mob_suspended_split
                    .map(|(d, _)| d.to_iso())
                    .or_else(|| mob.mob_closing_split.map(|(d, _, _)| d.to_iso()))
                    .or_else(|| restarts_today.then(|| ctx.snapshot.to_iso()))
                    .or_else(|| mob_forced_open_split.map(|d| d.to_iso())),
                BillingModel::Amortized => amort.amort_closing_split
                    .map(|(d, _, _)| d.to_iso())
                    .or_else(|| restarts_today.then(|| ctx.snapshot.to_iso())),
                BillingModel::DailySimpleInterest => None,
            }
        },
        current_period_pre_split_interest_cents: if cls.is_paid_in_full {
            None
        } else {
            match ctx.input.billing_model {
                BillingModel::MonthlyOnBalance => mob_suspended_split
                    .map(|(_, psi)| psi)
                    .or_else(|| mob.mob_closing_split.map(|(_, psi, _)| psi))
                    .or(restarts_today.then_some(0))
                    .or(mob_forced_open_split.map(|_| 0)),
                BillingModel::Amortized => amort.amort_closing_split
                    .map(|(_, psi, _)| psi)
                    .or(restarts_today.then_some(0)),
                BillingModel::DailySimpleInterest => None,
            }
        },
        current_period_pre_split_whole_share_interest_cents: if cls.is_paid_in_full {
            None
        } else if ctx.input.billing_model == BillingModel::MonthlyOnBalance
            && mob_suspended_split.is_none()
        {
            match (mob.mob_closing_split, mob.mob_closing_split_wps) {
                (Some((d_dc, psi_dc, _)), Some((d_wps, psi_wps, _)))
                    if d_dc == d_wps && psi_wps != psi_dc =>
                {
                    Some(psi_wps)
                }
                _ => None,
            }
        } else {
            None
        },
        current_period_stub_principal_cents: if cls.is_paid_in_full {
            None
        } else {
            match ctx.input.billing_model {
                BillingModel::Amortized => amort.amort_closing_split.and_then(|(_, _, sp)| sp),
                BillingModel::MonthlyOnBalance => {
                    if mob_suspended_split.is_some() {
                        None
                    } else {
                        mob.mob_closing_split.and_then(|(_, _, sp)| sp)
                    }
                }
                _ => None,
            }
        },
        current_period_split_deltas: if cls.is_paid_in_full {
            Vec::new()
        } else if ctx.input.billing_model == BillingModel::MonthlyOnBalance
            && mob_suspended_split.is_none()
        {
            mob.mob_closing_split_deltas.clone()
        } else if ctx.input.billing_model == BillingModel::DailySimpleInterest
            || (ctx.input.billing_model == BillingModel::Amortized
                && amort.amort_post_near_payoff_final.is_none())
        {
            if let Some(ps) = closing_current_period_start.as_deref().and_then(Ymd::parse) {
                let src = if ctx.input.billing_model == BillingModel::Amortized {
                    ctx.amort_paid_ahead
                } else {
                    ctx.principal_moves
                };
                let mut agg: Vec<(Ymd, i64)> = src
                    .iter()
                    .copied()
                    .filter(|&(d, a)| a != 0 && d > ps && d <= ctx.snapshot)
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
                merged
                    .into_iter()
                    .filter(|&(_, a)| a != 0)
                    .map(|(d, delta_cents)| ServicingOpeningSplitDelta {
                        date: d.to_iso(),
                        delta_cents,
                    })
                    .collect()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        },
        regular_payment_cents: if cls.is_paid_in_full || ctx.closing_regular_pmt <= 0 {
            None
        } else {
            Some(ctx.closing_regular_pmt)
        },
        current_period_scheduled_interest_cents: closing_current_period_scheduled_interest_cents,
        current_period_annual_rate_pct: closing_current_period_annual_rate_pct,
        current_period_unpaid_interest_cents: closing_current_period_unpaid_interest_cents,
        current_period_paid_interest_cents: closing_current_period_paid_interest_cents,
        prepaid_future_periods: closing_prepaid_future_periods,
        pending_changes: Vec::new(),
        open_billed_principal_cents: (ctx.input.billing_model == BillingModel::MonthlyOnBalance
            && ctx.input.regular_payments_count_from == RegularPaymentCountRule::DueDate
            && !cls.is_paid_in_full
            && closing_payments_left > 0)
            .then_some(mob.mob_closing_open_billed_prin),
        added_interest_cents: if cls.is_paid_in_full {
            None
        } else {
            closing_added_interest_cents
        },
        current_period_payment_frequency: closing_current_period_payment_frequency,
        payment_frequency: Some(ctx.active_freq),
        current_period_forced_by_days: !cls.is_paid_in_full
            && ctx.input.billing_model == BillingModel::MonthlyOnBalance
            && (mob_forced_open_split.is_some()
                || first_future_bill_idx.is_some_and(|fi| {
                    Ymd::parse(&state.bills[fi].period_start)
                        .is_some_and(|ps_fi| ctx.rate_timeline.has_suspension_in(ps_fi, ctx.bill_dates[fi].1))
                })
                || (ctx.input.partial_months.period_length_is_by_days()
                    && first_future_bill_idx.is_some_and(|fi| {
                        let pair_fi = ctx.period_sm_pairs
                            .get(fi)
                            .copied()
                            .unwrap_or(ctx.active_sm_pair);
                        if pair_fi == ctx.active_sm_pair {
                            return false;
                        }
                        let freq_fi = ctx.period_freqs
                            .get(fi)
                            .copied()
                            .unwrap_or(ctx.active_freq);
                        let anc_fi = ctx.period_anchor_days
                            .get(fi)
                            .copied()
                            .unwrap_or(ctx.effective_first_anchor);
                        let due_fi = ctx.bill_dates[fi].1;
                        Ymd::parse(&state.bills[fi].period_start).is_some_and(|ps_fi| {
                            !freq_fi.is_whole_period(ps_fi, due_fi, anc_fi, pair_fi)
                                && freq_fi.is_whole_period(ps_fi, due_fi, anc_fi, ctx.active_sm_pair)
                        })
                    }))),
    };
    // #169, #195: Carry agreements dated `<= snapshot` whose effect falls after `snapshot`
    // (`SKIP`, `TERM`, `PAYMENT`, `RATE` with `payment: Recalculate` and a future `firstDueDate`,
    // an active temporary `RATE`, a deferred permanent `RATE`, and `DUE_DATE` for a bill after `nextDueDate`).
    let after_snapshot = |d: &str| Ymd::parse(d).is_some_and(|d| d > ctx.snapshot);
    // #111, #295: An open-ended `PAYMENT` ends when a later `RECALCULATE` sets a new payment,
    // including the recalculation at the end of a temporary rate.
    let replaced_by_recalculation = |agreed: Ymd| {
        ctx.parsed_changes.iter().filter(|c| c.eff <= ctx.snapshot).any(|c| match c.change {
            ServicingChange::Rate { payment: RateChangePaymentRule::Recalculate, first_due_date, until, .. } => {
                (c.eff > agreed && !first_due_date.as_deref().is_some_and(&after_snapshot))
                    || until.as_deref().and_then(Ymd::parse).is_some_and(|u| u > agreed && u <= ctx.snapshot)
            }
            ServicingChange::Term { payment: TermChangePaymentRule::Recalculate, first_due_date, .. } => {
                c.eff > agreed && !first_due_date.as_deref().is_some_and(&after_snapshot)
            }
            _ => false,
        })
    };
    let pending: Vec<&ServicingChange> = ctx.parsed_changes
        .iter()
        .filter(|c| c.eff <= ctx.snapshot && !cls.is_paid_in_full)
        // #191: A new agreement (`MODIFY`, `FREQUENCY`) replaced what was agreed before it.
        .filter(|c| ctx.agreement_days.last().is_none_or(|&a| c.eff > a))
        .filter(|c| {
            !matches!(c.change, ServicingChange::Payment { last_due_date: None, .. })
                || !replaced_by_recalculation(c.eff)
        })
        .map(|c| c.change)
        .filter(|c| match c {
            ServicingChange::Skip { id, due_date, .. } => {
                after_snapshot(due_date)
                    && !state.warnings
                        .iter()
                        .any(|w| w.code == "SKIP_ALREADY_PAID" && w.id.as_deref() == Some(id.as_str()))
                    && state
                        .bills
                        .iter()
                        .any(|b| b.due_date == *due_date && !skip_settled_by_np(b))
            }
            ServicingChange::Term {
                first_due_date: Some(first),
                ..
            } => after_snapshot(first),
            ServicingChange::Payment { last_due_date, .. } => {
                last_due_date.as_deref().is_none_or(&after_snapshot)
            }
            ServicingChange::Rate {
                payment: RateChangePaymentRule::Recalculate,
                first_due_date: Some(first),
                until,
                ..
            } if after_snapshot(first) => until.as_deref().is_none_or(&after_snapshot),
            // #195: A temporary rate still in force carries its start date and payment rule.
            ServicingChange::Rate { until: Some(until), .. } => after_snapshot(until),
            // #195/#106: A permanent rate deferred until an active temporary rate ends.
            ServicingChange::Rate {
                until: None,
                effective_date,
                ..
            } => Ymd::parse(effective_date)
                .and_then(|d| ctx.rate_timeline.contract_rate_at(d).1)
                .is_some_and(|u| u > ctx.snapshot),
            // #195: A due date moved for a bill strictly after `nextDueDate`.
            ServicingChange::DueDate { id, due_date, .. } => {
                after_snapshot(due_date)
                    && first_future_bill_idx.is_some_and(|fi| {
                        !state.bills[fi].change_ids.contains(id)
                            && state.bills[fi + 1..].iter().any(|b| b.change_ids.contains(id))
                    })
            }
            _ => false,
        })
        .collect();
    let rate_in_force = |c: &ServicingChange| match c {
        ServicingChange::Rate {
            until: Some(_),
            payment,
            first_due_date,
            ..
        } => {
            *payment != RateChangePaymentRule::Recalculate
                || !first_due_date.as_deref().is_some_and(&after_snapshot)
        }
        ServicingChange::Rate {
            until: None,
            first_due_date,
            ..
        } => !first_due_date.as_deref().is_some_and(&after_snapshot),
        _ => false,
    };
    let first_moved_due_date = pending
        .iter()
        .filter_map(|c| match c {
            ServicingChange::DueDate { due_date, .. } => Ymd::parse(due_date),
            _ => None,
        })
        .min();
    let closing_snapshot = if pending.is_empty() {
        closing_snapshot
    } else {
        // Pending `SKIP` stays in the snapshot run so `first_future_bill_idx` and `paidAheadCents` align;
        // subtract extending skips from `paymentsLeft`. Drop a pending `SKIP` only when it targets a bill
        // created by a dropped pending `TERM` (#193) or falls on/after a pending `DUE_DATE` (#195).
        let skips_that_extend = pending
            .iter()
            .filter(|c| matches!(c, ServicingChange::Skip { extend_term: true, .. }))
            .count() as u32;
        let dropped_term_ids: HashSet<&str> = pending
            .iter()
            .filter_map(|c| match c {
                ServicingChange::Term { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        let mut without = ctx.input.clone();
        let mut without_modified = false;
        let mut next_changes: Vec<ServicingChange> = Vec::with_capacity(without.changes.len());
        for mut c in without.changes {
            let is_pending = pending.iter().any(|p| p.id() == c.id());
            let before_the_move = first_moved_due_date.is_some_and(|moved| {
                match &c {
                    ServicingChange::Skip { due_date: d, .. }
                    | ServicingChange::Payment { first_due_date: d, .. }
                    | ServicingChange::Term { first_due_date: Some(d), .. }
                    | ServicingChange::Rate { first_due_date: Some(d), .. } => Ymd::parse(d),
                    _ => None,
                }
                .is_some_and(|d| d < moved)
            });
            if !is_pending || rate_in_force(&c) {
                next_changes.push(c);
                continue;
            }
            match &mut c {
                ServicingChange::Payment { .. } => {
                    if first_moved_due_date.is_none() || before_the_move {
                        next_changes.push(c);
                    } else {
                        without_modified = true;
                    }
                }
                ServicingChange::Skip { due_date, .. } => {
                    let targets_dropped_term_bill = !dropped_term_ids.is_empty()
                        && state.bills.iter().any(|b| {
                            b.due_date == *due_date
                                && b.change_ids
                                    .iter()
                                    .any(|cid| dropped_term_ids.contains(cid.as_str()))
                        });
                    let on_or_after_move = first_moved_due_date
                        .is_some_and(|moved| Ymd::parse(due_date).is_some_and(|d| d >= moved));
                    if targets_dropped_term_bill || on_or_after_move {
                        without_modified = true;
                    } else {
                        next_changes.push(c);
                    }
                }
                ServicingChange::Rate {
                    payment,
                    first_due_date,
                    ..
                } => {
                    // Rewrite in-place to Keep / None so the new rate stays active while preserving
                    // pre-recalculation regularPaymentCents (#169 audit expansion, #195).
                    *payment = RateChangePaymentRule::Keep;
                    *first_due_date = None;
                    without_modified = true;
                    next_changes.push(c);
                }
                _ => {
                    // Pending TERM or DUE_DATE: drop from `without`.
                    without_modified = true;
                }
            }
        }
        if let Some(op_mut) = without.opening.as_mut() {
            op_mut
                .pending_changes
                .retain(|c| next_changes.iter().any(|k| k.id() == c.id()));
        }
        without.changes = next_changes;
        let mut snap = if !without_modified {
            ServicingOpeningState {
                payments_left: closing_snapshot.payments_left.saturating_sub(skips_that_extend),
                ..closing_snapshot
            }
        } else {
            let pre_snap =
                evaluate_servicing_loan_inner(&without, true, None, None, None, &[])?.closing_snapshot;
            let pending_term_added: u32 = pending
                .iter()
                .filter_map(|c| match c {
                    ServicingChange::Term { add_payments, .. } => Some(*add_payments),
                    _ => None,
                })
                .fold(0u32, u32::saturating_add);
            let pending_alters_regular_pmt = pending.iter().any(|c| match c {
                ServicingChange::Term { .. } => true,
                ServicingChange::Rate {
                    payment: RateChangePaymentRule::Recalculate,
                    first_due_date: Some(fd),
                    ..
                } => after_snapshot(fd),
                _ => false,
            });
            ServicingOpeningState {
                payments_left: closing_snapshot
                    .payments_left
                    .saturating_sub(skips_that_extend.saturating_add(pending_term_added)),
                regular_payment_cents: if pending_alters_regular_pmt {
                    pre_snap.regular_payment_cents
                } else {
                    closing_snapshot.regular_payment_cents
                },
                due_day: if first_moved_due_date.is_some() {
                    pre_snap.due_day
                } else {
                    closing_snapshot.due_day
                },
                due_days: if first_moved_due_date.is_some() {
                    pre_snap.due_days
                } else {
                    closing_snapshot.due_days
                },
                ..closing_snapshot
            }
        };
        let has_pending_term = pending.iter().any(|c| matches!(c, ServicingChange::Term { .. }));
        let mut emitted_pending: Vec<ServicingChange> = Vec::with_capacity(pending.len() + 1);
        for c in pending {
            match c {
                ServicingChange::Term {
                    id,
                    effective_date,
                    entered_date,
                    add_payments,
                    payment: TermChangePaymentRule::Recalculate,
                    first_due_date: Some(first),
                } if after_snapshot(first) => {
                    // #348: A TERM(RECALCULATE) with a future `firstDueDate` already locked its
                    // payment on `effective_date`; preserve it as KEEP + locked PAYMENT so extra
                    // principal paid before `closingSnapshot.asOf` does not re-solve the installment.
                    let is_regular_term_bill = |idx: usize, b: &ServicingBill| {
                        b.due_date.as_str() >= first.as_str()
                            && !ctx.is_io_bill.get(idx).copied().unwrap_or(false)
                            && !ctx.skipped_set.contains(&b.bill_no)
                            && b.total_due_cents > 0
                    };
                    let prev_nb_of = |idx: usize| {
                        idx.checked_sub(1)
                            .and_then(|p| ctx.next_bill_carried_after.get(p).copied())
                            .unwrap_or(0)
                    };
                    let last_idx = state.bills.len().saturating_sub(1);
                    let locked_pmt = state
                        .bills
                        .iter()
                        .enumerate()
                        .find(|&(idx, b)| {
                            is_regular_term_bill(idx, b)
                                && b.total_paid_cents == 0
                                && prev_nb_of(idx) == 0
                                && idx < last_idx
                        })
                        .or_else(|| {
                            state.bills.iter().enumerate().find(|&(idx, b)| {
                                is_regular_term_bill(idx, b)
                                    && b.total_paid_cents == 0
                                    && prev_nb_of(idx) == 0
                            })
                        })
                        .or_else(|| {
                            state
                                .bills
                                .iter()
                                .enumerate()
                                .find(|&(idx, b)| is_regular_term_bill(idx, b))
                        })
                        .map(|(idx, b)| {
                            (b.scheduled_interest_cents - prev_nb_of(idx))
                                .max(0)
                                .saturating_add(b.scheduled_principal_cents)
                        })
                        .filter(|&v| v > 0)
                        .unwrap_or(ctx.active_regular_pmt);
                    emitted_pending.push(ServicingChange::Term {
                        id: id.clone(),
                        effective_date: effective_date.clone(),
                        entered_date: entered_date.clone(),
                        add_payments: *add_payments,
                        payment: TermChangePaymentRule::Keep,
                        first_due_date: Some(first.clone()),
                    });
                    if locked_pmt > 0 {
                        emitted_pending.push(ServicingChange::Payment {
                            id: format!("{}:locked_payment", id),
                            effective_date: effective_date.clone(),
                            entered_date: None,
                            payment_cents: locked_pmt,
                            first_due_date: first.clone(),
                            last_due_date: None,
                        });
                    }
                }
                ServicingChange::Rate {
                    id,
                    effective_date,
                    payment: RateChangePaymentRule::Recalculate,
                    first_due_date: Some(first),
                    until: None,
                    ..
                } if !has_pending_term && ctx.active_regular_pmt > 0 => {
                    emitted_pending.push(ServicingChange::Payment {
                        id: id.clone(),
                        effective_date: effective_date.clone(),
                        entered_date: None,
                        payment_cents: ctx.active_regular_pmt,
                        first_due_date: first.clone(),
                        last_due_date: None,
                    });
                }
                ServicingChange::Rate {
                    effective_date,
                    until: Some(_),
                    payment: RateChangePaymentRule::ReduceByInterestSaved,
                    ..
                } if Ymd::parse(effective_date).is_some_and(|te| {
                    ctx.parsed_changes.iter().any(|later| {
                        later.eff > te
                            && later.eff <= ctx.snapshot
                            && match later.change {
                                ServicingChange::Term {
                                    payment: TermChangePaymentRule::Recalculate,
                                    first_due_date: ref fd,
                                    ..
                                } => fd.as_deref().is_none_or(|d| !after_snapshot(d)),
                                ServicingChange::Rate {
                                    payment: RateChangePaymentRule::Recalculate,
                                    first_due_date: ref fd,
                                    ..
                                } => {
                                    ctx.rate_timeline
                                        .contract_rate_at(later.eff)
                                        .1
                                        .is_none_or(|u| u <= ctx.snapshot)
                                        && fd.as_deref().is_none_or(|d| !after_snapshot(d))
                                }
                                ServicingChange::Modify { .. } => true,
                                _ => false,
                            }
                    })
                }) => {
                    let mut rewritten = c.clone();
                    if let ServicingChange::Rate { payment, .. } = &mut rewritten {
                        *payment = RateChangePaymentRule::Recalculate;
                    }
                    emitted_pending.push(rewritten);
                }
                other => emitted_pending.push(other.clone()),
            }
        }
        snap.pending_changes = emitted_pending;
        snap
    };


    Ok(carry_bills_with_their_own_amount(ctx, state.bills, first_future_bill_idx, closing_snapshot))
}

/// A `RECALCULATE` leaves a later bill alone when money is already on it (#105, #122), so that bill
/// asks another amount than the regular payment. Emit a single-bill `PAYMENT` in `pendingChanges`
/// so the next run keeps it (#295).
fn carry_bills_with_their_own_amount(
    ctx: &PostLoopContext<'_>,
    bills: &[ServicingBill],
    first_future_bill_idx: Option<usize>,
    mut snap: ServicingOpeningState,
) -> ServicingOpeningState {
    let recalculated = ctx
        .parsed_changes
        .iter()
        .filter(|c| c.eff <= ctx.snapshot && ctx.agreement_days.last().is_none_or(|&a| c.eff > a))
        .rfind(|c| {
            matches!(
                c.change,
                ServicingChange::Rate { payment: RateChangePaymentRule::Recalculate, .. }
                    | ServicingChange::Term { payment: TermChangePaymentRule::Recalculate, .. }
            )
        });
    let (Some(first), Some(recalculated), Some(regular)) =
        (first_future_bill_idx, recalculated, snap.regular_payment_cents)
    else {
        return snap;
    };
    if snap
        .pending_changes
        .iter()
        .any(|c| matches!(c, ServicingChange::Rate { payment: RateChangePaymentRule::ReduceByInterestSaved, .. }))
    {
        return snap;
    }
    let on_day = recalculated.eff.to_iso();
    let asked_next = |due: &str| {
        snap.pending_changes
            .iter()
            .filter_map(|c| match c {
                ServicingChange::Payment { payment_cents, first_due_date, last_due_date, .. }
                    if first_due_date.as_str() <= due && last_due_date.as_deref().is_none_or(|l| due <= l) =>
                {
                    Some(*payment_cents)
                }
                _ => None,
            })
            .next_back()
            .unwrap_or(regular)
    };
    let own: Vec<ServicingChange> = (first..bills.len().saturating_sub(1))
        .filter_map(|i| {
            let b = &bills[i];
            let on_top = if i > 0 {
                ctx.next_bill_carried_after.get(i - 1).copied().unwrap_or(0)
            } else {
                ctx.opening_next_bill_int
            };
            let cents = b
                .scheduled_interest_cents
                .saturating_add(b.scheduled_principal_cents)
                .saturating_sub(on_top);
            // Hardening: never emit an invalid `paymentCents: 0` pending change for a `$0.00` closed bill.
            let kept = cents > 0
                && b.payments.iter().any(|p| p.effective_date.as_str() <= on_day.as_str())
                && !ctx.is_io_bill.get(i).copied().unwrap_or(false)
                && !ctx.skipped_set.contains(&b.bill_no)
                && cents != asked_next(&b.due_date);
            kept.then(|| ServicingChange::Payment {
                id: format!("{}:{}", recalculated.change.id(), b.due_date),
                effective_date: on_day.clone(),
                entered_date: None,
                payment_cents: cents,
                first_due_date: b.due_date.clone(),
                last_due_date: Some(b.due_date.clone()),
            })
        })
        .collect();
    snap.pending_changes.extend(own);
    snap
}
