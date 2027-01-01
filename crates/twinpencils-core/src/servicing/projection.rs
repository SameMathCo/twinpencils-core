use super::helpers::*;
use super::post_loop::*;
use super::rate_timeline::*;
use super::refunds_and_reopen::*;
use super::types::*;
use crate::calendar::{calculate_payoff_quote, days_between_convention, DayCountConvention};
use crate::date::{days_in_month, days_in_year, Ymd};
use crate::dsi::{accrue_across_rates_and_anchors, accrue_across_rates_and_anchors_with_carry, accrue_within_billing_period, AccrualStretchLine, DsiInterestRoundingRule, WithinBillingPeriodAccrual};
use crate::rounding::{round_rational, RoundingMode};
use crate::{checked_add_i64, checked_sub_i64, i128_to_i64_checked};

pub(super) fn classify_bills_and_payoff(
    ctx: &PostLoopContext<'_>,
    state: &mut PostLoopMut<'_>,
    dsi: &DsiClosingState,
    amort: &mut AmortClosingState,
    mut payoff_out: PayoffScheduleOut<'_>,
) -> Result<ClassifyBillsOutput, String> {
    // 3. Classify bill statuses as of snapshot_date & compute highlights/payoff
    let mut max_days_past_due = 0i64;
    let mut total_past_due_cents = 0i64;
    let mut open_bill_count = 0usize;
    let mut bills_paid = 0usize;
    let mut last_satisfied_bill_no = None;
    let mut next_upcoming_due_date = None;

    let pmi_now = ctx.post_maturity_interest_cents.max(0);
    let last_nz_idx_init = state.bills.iter().rposition(|b| b.total_due_cents > 0);
    let last_bill_orig_total_due: Option<i64> =
        last_nz_idx_init.map(|i| bill_pct_rule_base(&state.bills[i], ctx.input.opening.as_ref()));

    if ctx.input.billing_model == BillingModel::Amortized
        && ctx.input.waterfall_scope == Some(WaterfallScope::AllDueBills)
        && !amort.amort_paid_off
    {
        // #181: Under ALL_DUE_BILLS (Loan B3), track installment delinquency from the cash on due
        // bills in due order; what a later bill already received does not make a due bill less late.
        let open = open_for_late_days(ctx.input, state.bills, ctx.bill_dates, ctx.snapshot);
        let pct_status = ctx.input.delinquency_threshold_pct_bps.map(|p| {
            super::helpers::pct_rule_status_remaining(
                state.bills,
                p,
                ctx.input.opening.as_ref(),
                pmi_now,
                last_bill_orig_total_due,
            )
        });
        for (bi, (b, &(open_ymd, due_ymd))) in state.bills.iter_mut().zip(ctx.bill_dates.iter()).enumerate() {
            let eff_due_ymd = ctx.bill_reopen_due_floor
                .get(bi)
                .and_then(|o| *o)
                .map_or(due_ymd, |fl| due_ymd.max(fl));
            b.split_payment = b.payments.len() > 1;
            let inst_due = b.total_due_cents;
            let inst_rem = open[bi];
            let covered = inst_due - inst_rem;
            let status_rem = pct_status.as_ref().map_or(inst_rem, |s| {
                let v = s.get(bi).copied().unwrap_or(inst_rem);
                if Some(bi) == last_nz_idx_init { v } else { v.min(inst_rem) }
            });
            if inst_rem == 0 {
                b.status = "PAID".into();
                if b.total_due_cents > 0 {
                    bills_paid += 1;
                    last_satisfied_bill_no = Some(b.bill_no);
                }
            } else if eff_due_ymd < ctx.snapshot
                && status_rem
                    > super::helpers::bill_delinquency_limit_cents(
                        ctx.input.delinquency_threshold_cents,
                        ctx.input.delinquency_threshold_pct_bps,
                        if ctx.input.delinquency_threshold_pct_bps.is_some() {
                            bill_pct_rule_base(b, ctx.input.opening.as_ref())
                        } else {
                            inst_due
                        },
                    )
            {
                let dpd = days_between_convention(eff_due_ymd, ctx.snapshot, DayCountConvention::ActualActual).max(0);
                b.days_past_due = dpd;
                if dpd > max_days_past_due {
                    max_days_past_due = dpd;
                }
                total_past_due_cents =
                    checked_add_i64(total_past_due_cents, inst_rem, "totalPastDueCents")?;
                open_bill_count += 1;
                b.status = if covered > 0 { "PARTIAL".into() } else { "PAST_DUE".into() };
            } else if eff_due_ymd < ctx.snapshot {
                b.days_past_due = 0;
                open_bill_count += 1;
                b.status = if covered > 0 { "PARTIAL".into() } else { "OPEN".into() };
            } else if open_ymd <= ctx.snapshot {
                open_bill_count += 1;
                b.status = if covered > 0 { "PARTIAL".into() } else { "OPEN".into() };
                if next_upcoming_due_date.is_none() {
                    next_upcoming_due_date = Some(b.due_date.clone());
                }
            } else {
                b.status = if covered > 0 { "PARTIAL".into() } else { "UPCOMING".into() };
                if next_upcoming_due_date.is_none() {
                    next_upcoming_due_date = Some(b.due_date.clone());
                }
            }
        }
    } else {
        let pct_status = ctx.input.delinquency_threshold_pct_bps.map(|p| {
            super::helpers::pct_rule_status_remaining(
                state.bills,
                p,
                ctx.input.opening.as_ref(),
                pmi_now,
                last_bill_orig_total_due,
            )
        });
        let bills_len = state.bills.len();
        for (bi, (b, &(open_ymd, due_ymd))) in state.bills.iter_mut().zip(ctx.bill_dates.iter()).enumerate() {
            let eff_due_ymd = ctx.bill_reopen_due_floor
                .get(bi)
                .and_then(|o| *o)
                .map_or(due_ymd, |fl| due_ymd.max(fl));
            b.split_payment = b.payments.len() > 1;
            let opening_sat_cents = ctx.input.delinquency_threshold_pct_bps.is_none()
                && ctx.input.delinquency_threshold_cents > 0
                && bi + 1 == bills_len
                && ctx.input.opening.as_ref().is_some_and(|op| {
                    let owed_ex_pmi = b.remaining_due_cents.max(0).saturating_sub(pmi_now);
                    op.unpaid_bills.iter().any(|ub| {
                        ub.due_date == b.due_date
                            && ub.delinquency_satisfied == Some(true)
                            && owed_ex_pmi <= ub.remaining_cents.max(0)
                    })
                });
            let status_rem = if let Some(s) = pct_status.as_ref() {
                let v = s.get(bi).copied().unwrap_or(b.remaining_due_cents);
                if Some(bi) == last_nz_idx_init { v } else { v.min(b.remaining_due_cents) }
            } else if opening_sat_cents {
                0
            } else {
                b.remaining_due_cents
            };
            if b.remaining_due_cents == 0 {
                b.status = "PAID".into();
                // Issue #29: skip empty $0 trailing bills when counting `billsPaid` and `lastSatisfiedBillNo`
                if b.total_due_cents > 0 {
                    bills_paid += 1;
                    last_satisfied_bill_no = Some(b.bill_no);
                }
            } else if eff_due_ymd < ctx.snapshot
                && status_rem
                    > super::helpers::bill_delinquency_limit_cents(
                        ctx.input.delinquency_threshold_cents,
                        ctx.input.delinquency_threshold_pct_bps,
                        if ctx.input.delinquency_threshold_pct_bps.is_some() {
                            bill_pct_rule_base(b, ctx.input.opening.as_ref())
                        } else {
                            b.total_due_cents
                        },
                    )
            {
                let dpd = days_between_convention(eff_due_ymd, ctx.snapshot, DayCountConvention::ActualActual).max(0);
                b.days_past_due = dpd;
                if dpd > max_days_past_due {
                    max_days_past_due = dpd;
                }
                total_past_due_cents =
                    checked_add_i64(total_past_due_cents, b.remaining_due_cents, "totalPastDueCents")?;
                open_bill_count += 1;
                b.status = if b.total_paid_cents > 0 {
                    "PARTIAL".into()
                } else {
                    "PAST_DUE".into()
                };
            } else if eff_due_ymd < ctx.snapshot {
                b.days_past_due = 0;
                open_bill_count += 1;
                b.status = if b.total_paid_cents > 0 {
                    "PARTIAL".into()
                } else {
                    "OPEN".into()
                };
            } else if open_ymd <= ctx.snapshot {
                open_bill_count += 1;
                b.status = if b.total_paid_cents > 0 {
                    "PARTIAL".into()
                } else {
                    "OPEN".into()
                };
                if next_upcoming_due_date.is_none() {
                    next_upcoming_due_date = Some(b.due_date.clone());
                }
            } else {
                b.status = if b.total_paid_cents > 0 {
                    "PARTIAL".into()
                } else {
                    "UPCOMING".into()
                };
                if next_upcoming_due_date.is_none() {
                    next_upcoming_due_date = Some(b.due_date.clone());
                }
            }
        }
    }

    let mut total_paid_principal = 0i64;
    let mut total_paid_interest = 0i64;
    let mut total_paid_fees = 0i64;
    for d in state.deposit_traces.iter().filter(|d| d.applied_as_of_snapshot) {
        total_paid_principal =
            checked_add_i64(total_paid_principal, d.allocated_principal_cents, "totalPaidPrincipalCents")?;
        total_paid_interest =
            checked_add_i64(total_paid_interest, d.allocated_interest_cents, "totalPaidInterestCents")?;
        total_paid_fees =
            checked_add_i64(total_paid_fees, d.allocated_fees_cents, "totalPaidFeesCents")?;
    }
    let mut total_scheduled_interest_cents = 0i64;
    let mut total_scheduled_fees_cents = 0i64;
    let mut unpaid_fees_now = 0i64;
    for (b, &(_, due_ymd)) in state.bills.iter().zip(ctx.bill_dates.iter()) {
        total_scheduled_interest_cents = checked_add_i64(
            total_scheduled_interest_cents,
            b.scheduled_interest_cents,
            "totalScheduledInterestCents",
        )?;
        total_scheduled_fees_cents = checked_add_i64(
            total_scheduled_fees_cents,
            b.scheduled_fees_cents,
            "totalScheduledFeesCents",
        )?;
        if due_ymd <= ctx.snapshot {
            unpaid_fees_now = checked_add_i64(
                unpaid_fees_now,
                (b.scheduled_fees_cents - b.paid_fees_cents).max(0),
                "unpaidFeesCents",
            )?;
        }
    }
    let mut fee_ledger: Vec<ServicingFeeRecord> = Vec::with_capacity(ctx.dated_fees.len());
    for df in ctx.dated_fees {
        let active_now = df.effective_date <= ctx.snapshot && df.waived_date.is_none_or(|w| ctx.snapshot < w);
        let rem_u = if active_now {
            (df.amount_cents - df.paid_cents).max(0)
        } else {
            0
        };
        if df.effective_date <= ctx.snapshot {
            let counted = if active_now { df.amount_cents } else { df.paid_cents };
            total_scheduled_fees_cents =
                checked_add_i64(total_scheduled_fees_cents, counted, "totalScheduledFeesCents")?;
            if let Some(wd) = df.waived_date.filter(|&w| w <= ctx.snapshot) {
                if df.paid_cents > 0 && df.paid_cents >= df.amount_cents {
                    state.warnings.push(ServicingWarning {
                        code: "WAIVED_FEE_ALREADY_PAID".into(),
                        id: Some(df.id.clone()),
                        date: Some(wd.to_iso()),
                        message: format!(
                            "Fee '{}' ({}¢) was already paid in full before waivedDate {}; waiver does not refund paid cash (record a deposit refund instead).",
                            df.id, df.amount_cents, wd
                        ),
                    });
                }
            }
        }
        unpaid_fees_now = checked_add_i64(unpaid_fees_now, rem_u, "unpaidFeesCents")?;
        fee_ledger.push(ServicingFeeRecord {
            id: df.id.clone(),
            effective_date: df.effective_date.to_iso(),
            amount_cents: df.amount_cents,
            kind: df.kind,
            waived_date: df.waived_date.map(|w| w.to_iso()),
            paid_cents: df.paid_cents,
            remaining_unpaid_cents: rem_u,
            paid_by_deposit_ids: df.paid_by.clone(),
        });
    }

    state.warnings.extend(std::iter::empty::<ServicingWarning>());
    let active_rate_m_at_snapshot = ctx.rate_timeline.effective_rate_at(ctx.snapshot);

    let calc_per_diem = |prin_c: i64| -> Result<i64, String> {
        if prin_c <= 0 || active_rate_m_at_snapshot <= 0 {
            return Ok(0);
        }
        if active_rate_m_at_snapshot % 100 == 0 {
            return Ok(calculate_payoff_quote(
                prin_c,
                active_rate_m_at_snapshot / 100,
                &ctx.snapshot.to_iso(),
                &ctx.snapshot.to_iso(),
                ctx.input.convention,
                ctx.input.rounding_mode,
                0,
            )?
            .per_diem_micro_cents);
        }
        let basis = match ctx.input.convention {
            DayCountConvention::ActualActual | DayCountConvention::ThirtyActual => {
                days_in_year(ctx.snapshot.year) as i128
            }
            DayCountConvention::ActualActualIcma => {
                12 * (days_in_month(ctx.snapshot.year, ctx.snapshot.month) as i128)
            }
            DayCountConvention::Actual365 => 365,
            _ => 360,
        };
        let num = (prin_c as i128)
            .checked_mul(active_rate_m_at_snapshot as i128)
            .ok_or_else(|| "perDiemMicroCents overflow".to_string())?;
        i128_to_i64_checked(
            round_rational(num, basis, RoundingMode::RoundHalfEven),
            "perDiemMicroCents",
        )
    };

    let (
        remaining_principal,
        accrued_interest_to_snapshot_cents,
        mut payoff_quote_cents,
        per_diem_micro_cents,
        prepaid_overpayment_refund,
        amort_ledger_principal_for_handoff,
        unearned_interest_paid_cents,
        mut payoff_accrual_principal_cents,
    ) = if ctx.cancel_date_as_of.is_some() {
        unpaid_fees_now = 0;
        *state.set_aside_cents = 0;
        (0, 0, 0, 0, 0, 0, 0, 0)
    } else if matches!(
        ctx.input.billing_model,
        BillingModel::DailySimpleInterest | BillingModel::MonthlyOnBalance
    ) {
        let pd = calc_per_diem(dsi.dsi_principal)?;
        let eff_dsi_unpaid_int = dsi.dsi_unpaid_interest.max(0);
        let raw_payoff = checked_add_i64(
            checked_add_i64(
                checked_add_i64(dsi.dsi_principal, *state.set_aside_cents, "payoffQuoteCents")?,
                eff_dsi_unpaid_int,
                "payoffQuoteCents",
            )?,
            unpaid_fees_now,
            "payoffQuoteCents",
        )?;
        // Issue #74 & #150: Subtract unused-day payoff credit (MOB) and excess unapplied interest credit (DSI & MOB) on open loans!
        if (dsi.dsi_principal > 0 || *state.set_aside_cents > 0) && dsi.dsi_unpaid_interest < 0 {
            let raw_cr = -dsi.dsi_unpaid_interest;
            let prin_and_sa = checked_add_i64(dsi.dsi_principal, *state.set_aside_cents, "unusedInterestCreditCents")?;
            let applied_cr = raw_cr.min(prin_and_sa);
            if raw_cr > applied_cr {
                state.warnings.push(ServicingWarning {
                    code: "INTEREST_CREDIT_EXCEEDS_BALANCE".into(),
                    id: None,
                    date: Some(ctx.snapshot.to_iso()),
                    message: format!(
                        "Unapplied interest credit ({}¢) exceeds remaining principal and set-aside ({}¢) on snapshot date {}; {}¢ could not be applied against principal (record a cash refund if due).",
                        raw_cr,
                        prin_and_sa,
                        ctx.snapshot.to_iso(),
                        raw_cr - applied_cr
                    ),
                });
            }
            if applied_cr > 0 {
                *state.unused_interest_credit_cents = checked_add_i64(
                    *state.unused_interest_credit_cents,
                    applied_cr,
                    "unusedInterestCreditCents",
                )?;
            }
        }
        let payoff_total = if (dsi.dsi_principal > 0 || *state.set_aside_cents > 0) && *state.unused_interest_credit_cents > 0 {
            (raw_payoff - *state.unused_interest_credit_cents).max(unpaid_fees_now)
        } else {
            raw_payoff
        };
        (dsi.dsi_principal, eff_dsi_unpaid_int, payoff_total, pd, 0i64, dsi.dsi_principal, 0i64, dsi.dsi_principal)
    } else if amort.amort_paid_off {
        unpaid_fees_now = 0;
        *state.set_aside_cents = 0;
        (0, 0, 0, 0, 0, 0, 0, 0)
    } else if let Some((np_d, np_prin, np_int)) = amort.amort_post_near_payoff_final {
        // Issue #49: Post-near-payoff residual balance accrues ONLY on the unpaid residual principal
        let stub = if ctx.snapshot > np_d && np_prin > 0 {
            accrue_across_rates_and_anchors(
                np_prin,
                np_d,
                ctx.snapshot,
                ctx.effective_base_rate_m,
                ctx.rate_overrides_m,
                ctx.input.convention,
                ctx.input.rounding_mode,
                ctx.effective_anchor_opt,
                ctx.anchor_schedule,
                ctx.ppy_u32,
                Some(&mut *state.accrual_lines),
                Some("Amortized post-near-payoff accrual"),
            )?
            .0
        } else {
            if !state.accrual_lines.iter().any(|l| {
                matches!(
                    l.note.as_deref(),
                    Some("Amortized post-near-payoff accrual" | "Amortized near-payoff settlement")
                )
            }) {
                state.accrual_lines.push(AccrualStretchLine {
                    from_date: np_d.to_iso(),
                    to_date: ctx.snapshot.to_iso(),
                    days: 0,
                    principal_cents: np_prin,
                    annual_rate_bps: (ctx.rate_timeline.effective_rate_at(ctx.snapshot) + 50) / 100,
                    annual_rate_pct: Some((ctx.rate_timeline.effective_rate_at(ctx.snapshot) as f64) / 10_000.0),
                    convention: ctx.input.convention,
                    interest_cents: 0,
                    note: Some("Amortized post-near-payoff accrual".into()),
                });
            }
            0
        };
        if let Some((range_through, out_slot)) = payoff_out.as_mut() {
            if *state.held_early_payments_cents == 0 {
                let span = ctx.snapshot.days_between(*range_through);
                let mut pr_days = Vec::with_capacity((span + 1) as usize);
                for offset in 0..=span {
                    let d = ctx.snapshot.add_days(offset);
                    let stub_d = if d > np_d && np_prin > 0 {
                        accrue_across_rates_and_anchors(
                            np_prin,
                            np_d,
                            d,
                            ctx.effective_base_rate_m,
                            ctx.rate_overrides_m,
                            ctx.input.convention,
                            ctx.input.rounding_mode,
                            ctx.effective_anchor_opt,
                            ctx.anchor_schedule,
                            ctx.ppy_u32,
                            None,
                            None,
                        )?
                        .0
                    } else {
                        0
                    };
                    let net_i_d = checked_add_i64(np_int, stub_d, "amortNpInt")?;
                    let eff_i_d = net_i_d.max(0);
                    let fees_d = sum_unpaid_fees_at(d, state.bills, ctx.bill_dates, ctx.dated_fees)?;
                    let prin_sa_d = checked_add_i64(np_prin, *state.set_aside_cents, "payoffQuoteCents")?;
                    let ex_cr_d = (-net_i_d).max(0).min(prin_sa_d);
                    let po_d = checked_add_i64(
                        checked_add_i64(prin_sa_d - ex_cr_d, eff_i_d, "payoffQuoteCents")?,
                        fees_d,
                        "payoffQuoteCents",
                    )?;
                    pr_days.push(PayoffScheduleDay {
                        date: d.to_iso(),
                        remaining_principal_cents: np_prin,
                        accrued_interest_cents: eff_i_d,
                        unpaid_fees_cents: fees_d,
                        payoff_quote_cents: po_d,
                    });
                }
                **out_slot = Some(pr_days);
            }
        }
        let net_int_signed = checked_add_i64(np_int, stub, "amortNpInt")?;
        let eff_int = net_int_signed.max(0);
        let pd = calc_per_diem(np_prin)?;
        let prin_sa_now = checked_add_i64(np_prin, *state.set_aside_cents, "payoffQuoteCents")?;
        let raw_cr_np = (-net_int_signed).max(0);
        let applied_cr_np = raw_cr_np.min(prin_sa_now);
        if raw_cr_np > applied_cr_np {
            state.warnings.push(ServicingWarning {
                code: "INTEREST_CREDIT_EXCEEDS_BALANCE".into(),
                id: None,
                date: Some(ctx.snapshot.to_iso()),
                message: format!(
                    "Unapplied interest credit ({}¢) exceeds remaining principal and set-aside ({}¢) on snapshot date {}; {}¢ could not be applied against principal (record a cash refund if due).",
                    raw_cr_np,
                    prin_sa_now,
                    ctx.snapshot.to_iso(),
                    raw_cr_np - applied_cr_np
                ),
            });
        }
        if applied_cr_np > 0 {
            *state.unused_interest_credit_cents = checked_add_i64(
                *state.unused_interest_credit_cents,
                applied_cr_np,
                "unusedInterestCreditCents",
            )?;
        }
        let payoff_total = checked_add_i64(
            checked_add_i64(prin_sa_now - applied_cr_np, eff_int, "payoffQuoteCents")?,
            unpaid_fees_now,
            "payoffQuoteCents",
        )?;
        (np_prin, eff_int, payoff_total, pd, 0i64, np_prin, 0i64, np_prin)
    } else {
        let amort_effective_paid_prin = checked_sub_i64(
            checked_add_i64(
                total_paid_principal,
                amort.amort_opening_prin_reclass,
                "amortEffectivePaidPrin",
            )?,
            amort.amort_unmatched_refund_prin,
            "amortEffectivePaidPrin",
        )?;
        // #371: Changes after the snapshot plan the bills to come again. The payoff of today counts on what was there before.
        let before = amort.before_forecast.take();
        let as_of_today = before.as_ref().map(|before| {
            let mut kept = state.bills.to_vec();
            for ((b, &(_, due)), &(opening, moved)) in kept.iter_mut().zip(ctx.bill_dates).zip(&before.balances) {
                if due > ctx.snapshot {
                    b.opening_balance_cents = opening;
                    b.balance_mod_cents = moved;
                }
            }
            kept
        });
        let payoff_bills: &[ServicingBill] = as_of_today.as_deref().unwrap_or(&*state.bills);
        let payoff_moves = before.as_ref().map_or(ctx.principal_moves, |b| b.principal_moves.as_slice());
        let payoff_refund_moves = before.as_ref().map_or(ctx.amort_refund_moves, |b| b.amort_refund_moves.as_slice());
        if let Some((range_through, out_slot)) = payoff_out.as_mut() {
            if *state.held_early_payments_cents == 0 {
                let span = ctx.snapshot.days_between(*range_through);
                let mut pr_days = Vec::with_capacity((span + 1) as usize);
                let pm_ref = payoff_moves;
                let arm_ref = payoff_refund_moves;
                for offset in 0..=span {
                    let d = ctx.snapshot.add_days(offset);
                    let qd = compute_amortized_payoff_as_of(
                        ctx.waived_skip_intervals,
                        d,
                        ctx.schedule_start,
                        ctx.opening_charged_through,
                        ctx.opening_stub_opt,
                        ctx.opening_split_opt,
            ctx.opening_prepaid_periods,
                        ctx.opening_prepaid_io,
                        ctx.opening_prepaid_io_orig_open,
                        ctx.initial_balance,
                        amort.amort_opening_int_remaining,
                        amort.amort_fee_pushed_int_final,
                        amort.amort_io_overpaid_credit_final,
                        ctx.bal_mods_as_of_snapshot,
                        amort_effective_paid_prin,
                        amort.amort_forgiven_prin,
                        amort.amort_int_credit_to_prin,
                        *state.set_aside_cents,
                        ctx.total_capitalized_principal_cents,
                        ctx.total_set_aside_from_principal_cents,
                        amort.amort_unapplied_int_credit_final,
                        pm_ref,
                        arm_ref,
                        payoff_bills,
                        ctx.bill_dates,
                        ctx.deferred_carried_after,
                        ctx.next_bill_carried_after,
                        ctx.at_end_carried_after,
                        ctx.opening_deferred_int,
                        ctx.opening_next_bill_int,
                        ctx.opening_at_end_int,
                        ctx.dated_fees,
                        ctx.effective_base_rate_m,
                        ctx.rate_overrides_m,
                        ctx.input.convention,
                        ctx.input.rounding_mode,
                        ctx.effective_anchor_opt,
                        ctx.anchor_schedule,
                        ctx.ppy_u32,
                        ctx.is_io_bill,
                        &amort.amort_prin_timeline_final,
                        None,
                    )?;
                    let fees_d = sum_unpaid_fees_at(d, state.bills, ctx.bill_dates, ctx.dated_fees)?;
                    pr_days.push(PayoffScheduleDay {
                        date: d.to_iso(),
                        remaining_principal_cents: qd.real_rem_prin,
                        accrued_interest_cents: qd.total_unpaid_interest,
                        unpaid_fees_cents: fees_d,
                        payoff_quote_cents: qd.payoff_total,
                    });
                }
                **out_slot = Some(pr_days);
            }
        }
        let q = compute_amortized_payoff_as_of(
            ctx.waived_skip_intervals,
            ctx.snapshot,
            ctx.schedule_start,
            ctx.opening_charged_through,
            ctx.opening_stub_opt,
            ctx.opening_split_opt,
            ctx.opening_prepaid_periods,
            ctx.opening_prepaid_io,
            ctx.opening_prepaid_io_orig_open,
            ctx.initial_balance,
            amort.amort_opening_int_remaining,
            amort.amort_fee_pushed_int_final,
            amort.amort_io_overpaid_credit_final,
            ctx.bal_mods_as_of_snapshot,
            amort_effective_paid_prin,
            amort.amort_forgiven_prin,
            amort.amort_int_credit_to_prin,
            *state.set_aside_cents,
            ctx.total_capitalized_principal_cents,
            ctx.total_set_aside_from_principal_cents,
            amort.amort_unapplied_int_credit_final,
            payoff_moves,
            payoff_refund_moves,
            payoff_bills,
            ctx.bill_dates,
            ctx.deferred_carried_after,
            ctx.next_bill_carried_after,
            ctx.at_end_carried_after,
            ctx.opening_deferred_int,
            ctx.opening_next_bill_int,
            ctx.opening_at_end_int,
            ctx.dated_fees,
            ctx.effective_base_rate_m,
            ctx.rate_overrides_m,
            ctx.input.convention,
            ctx.input.rounding_mode,
            ctx.effective_anchor_opt,
            ctx.anchor_schedule,
            ctx.ppy_u32,
            ctx.is_io_bill,
            &amort.amort_prin_timeline_final,
            Some(&mut *state.accrual_lines),
        )?;
        // Issue #80 & #150: Report REAL unpaid principal in `remainingPrincipalCents`, unearned future-bill
        // interest separately in `unearnedInterestPaidCents`, and any excess unapplied interest credit in `unusedInterestCreditCents`.
        if q.unabsorbable_int_credit > 0 {
            state.warnings.push(ServicingWarning {
                code: "INTEREST_CREDIT_EXCEEDS_BALANCE".into(),
                id: None,
                date: Some(ctx.snapshot.to_iso()),
                message: format!(
                    "Unapplied interest credit ({}¢) exceeds remaining principal and set-aside on snapshot date {}; {}¢ could not be applied against principal (record a cash refund if due).",
                    q.excess_int_credit + q.unabsorbable_int_credit,
                    ctx.snapshot.to_iso(),
                    q.unabsorbable_int_credit
                ),
            });
        }
        if q.excess_int_credit > 0 {
            *state.unused_interest_credit_cents = checked_add_i64(
                *state.unused_interest_credit_cents,
                q.excess_int_credit,
                "unusedInterestCreditCents",
            )?;
        }
        amort.amort_closing_stub_earned = Some(q.stub_earned);
        amort.amort_closing_split = match (q.closing_split_date, q.closing_pre_split_int) {
            (Some(sd), Some(psi)) => Some((sd, psi, q.closing_stub_prin)),
            _ => None,
        };
        let pd = calc_per_diem(q.real_rem_prin)?;
        (
            q.real_rem_prin,
            q.total_unpaid_interest,
            q.payoff_total,
            pd,
            q.prepaid_overpayment,
            q.real_rem_prin,
            q.unearned_interest_paid,
            q.payoff_accrual_principal_cents,
        )
    };

    *state.total_overpayment_cents = checked_add_i64(
        *state.total_overpayment_cents,
        prepaid_overpayment_refund,
        "unallocatedOverpaymentCents",
    )?;

    // #145 Missing #4: Report settled rebate when closed early, else deduct unearned origination fee rebate from open payoff quote.
    let origination_fee_rebate_cents = if ctx.settled_origination_fee_rebate_cents > 0 {
        ctx.settled_origination_fee_rebate_cents
    } else {
        let raw_orig_rebate = if ctx.cancel_date_as_of.is_some() || amort.amort_paid_off || payoff_quote_cents <= 0 {
            0i64
        } else {
            calc_origination_fee_rebate(ctx.input, ctx.start, ctx.bill_dates.iter().map(|&(_, d)| d), ctx.snapshot)?
        };
        let reb = raw_orig_rebate.min(payoff_quote_cents.max(0));
        if reb > 0 {
            payoff_quote_cents = (payoff_quote_cents - reb).max(0);
        }
        reb
    };

    // Issue #36 (item 4), #338 & #352: chronological small-balance write-off is resolved in `engine.rs`
    // via `resolve_small_balance_writeoff`; keep its amount even if a later cash refund reopens the loan.
    let written_off_small_balance_cents = ctx.written_off_small_balance_cents;

    let is_paid_in_full = if ctx.cancel_date_as_of.is_some() || amort.amort_paid_off {
        true
    } else if matches!(
        ctx.input.billing_model,
        BillingModel::DailySimpleInterest | BillingModel::MonthlyOnBalance
    ) {
        remaining_principal == 0
            && *state.set_aside_cents == 0
            && accrued_interest_to_snapshot_cents == 0
            && unpaid_fees_now == 0
    } else {
        payoff_quote_cents == 0 && *state.set_aside_cents == 0 && unpaid_fees_now == 0
    };

    // #335 item 7: Warn when SET_ASIDE or explicit FORGIVE requested more than the available balance and was clamped.
    {
        let sa_prin_req: i128 = ctx
            .parsed_changes
            .iter()
            .filter(|pc| pc.eff <= ctx.snapshot)
            .filter_map(|pc| match pc.change {
                ServicingChange::SetAside { principal_cents, .. } => Some(*principal_cents as i128),
                ServicingChange::Modify { set_aside_cents, .. } => set_aside_cents.map(|v| v as i128),
                _ => None,
            })
            .sum();
        if sa_prin_req > (ctx.total_set_aside_from_principal_cents as i128) {
            if let Some(pc) = ctx.parsed_changes.iter().find(|pc| {
                pc.eff <= ctx.snapshot
                    && matches!(
                        pc.change,
                        ServicingChange::SetAside { principal_cents, .. } if *principal_cents > 0
                    )
            }) {
                state.warnings.push(ServicingWarning {
                    code: "CHANGE_EXCEEDS_BALANCE".into(),
                    id: Some(pc.change.id().to_string()),
                    date: Some(pc.eff.to_iso()),
                    message: format!(
                        "SET_ASIDE '{}' requested more principal than remained ({}¢ applied of {}¢ requested); clamped to available balance.",
                        pc.change.id(),
                        ctx.total_set_aside_from_principal_cents,
                        sa_prin_req
                    ),
                });
            }
        }
        let fg_req: i128 = ctx
            .parsed_changes
            .iter()
            .filter(|pc| pc.eff <= ctx.snapshot)
            .filter_map(|pc| match pc.change {
                ServicingChange::Forgive {
                    principal_cents,
                    interest_cents,
                    fees_cents,
                    forgive_remaining: false,
                    ..
                } => Some((*principal_cents as i128) + (*interest_cents as i128) + (*fees_cents as i128)),
                _ => None,
            })
            .sum();
        if fg_req > (ctx.total_forgiven_cents as i128) {
            if let Some(pc) = ctx.parsed_changes.iter().find(|pc| {
                pc.eff <= ctx.snapshot
                    && matches!(
                        pc.change,
                        ServicingChange::Forgive {
                            principal_cents,
                            interest_cents,
                            fees_cents,
                            forgive_remaining: false,
                            ..
                        } if *principal_cents > 0 || *interest_cents > 0 || *fees_cents > 0
                    )
            }) {
                state.warnings.push(ServicingWarning {
                    code: "CHANGE_EXCEEDS_BALANCE".into(),
                    id: Some(pc.change.id().to_string()),
                    date: Some(pc.eff.to_iso()),
                    message: format!(
                        "FORGIVE '{}' requested more than remained ({}¢ forgiven of {}¢ requested); clamped to available balance.",
                        pc.change.id(),
                        ctx.total_forgiven_cents,
                        fg_req
                    ),
                });
            }
        }
    }

    // Issue #135: Warn when a negative interestAdjustment lands after the loan is already paid off.
    if is_paid_in_full && ctx.cancel_date_as_of.is_none() {
        if let Some(po_d) = *state.paid_off_date {
            for &(adj_d, _, adj) in ctx.parsed_int_adjs {
                if adj.amount_cents < 0 && adj_d > po_d && adj_d <= ctx.snapshot {
                    state.warnings.push(ServicingWarning {
                        code: "POST_PAYOFF_INTEREST_CREDIT".into(),
                        id: Some(adj.id.clone()),
                        date: Some(adj_d.to_iso()),
                        message: format!(
                            "Negative interestAdjustment {} ({}¢) on {} occurred after paidOffDate {}; accounting interest credits after payoff do not create a cash refund (record a deposit refund instead).",
                            adj.id,
                            adj.amount_cents,
                            adj_d.to_iso(),
                            po_d.to_iso()
                        ),
                    });
                }
            }
        }
    }

    if is_paid_in_full {
        payoff_accrual_principal_cents = 0;
        for b in &mut *state.bills {
            if b.remaining_due_cents > 0 || b.days_past_due > 0 || b.status != "PAID" {
                b.remaining_due_cents = 0;
                b.days_past_due = 0;
                b.status = "PAID".into();
            }
        }
        bills_paid = state.bills.iter().filter(|b| b.total_due_cents > 0).count();
        open_bill_count = 0;
        total_past_due_cents = 0;
        max_days_past_due = 0;
        last_satisfied_bill_no = state.bills.iter().rev().find(|b| b.total_due_cents > 0).map(|b| b.bill_no);
        next_upcoming_due_date = None;
    } else if remaining_principal == 0
        && *state.set_aside_cents == 0
        && payoff_quote_cents > 0
        && payoff_quote_cents
            == fee_ledger
                .iter()
                .map(|f| f.remaining_unpaid_cents.max(0))
                .fold(0i64, i64::saturating_add)
    {
        // Only dated fees are owed. An early payoff settled the last bill for less than it asked (interest to that
        // day), and a fee that follows does not bring the rest of that bill back.
        for (b, &(_, d)) in state.bills.iter_mut().zip(ctx.bill_dates.iter()) {
            if d >= ctx.snapshot || b.remaining_due_cents == 0 {
                continue;
            }
            let cut = b.remaining_due_cents;
            let cut_int = cut.min((b.scheduled_interest_cents - b.paid_interest_cents).max(0));
            let cut_prin = (cut - cut_int).min((b.scheduled_principal_cents - b.paid_principal_cents).max(0));
            b.scheduled_interest_cents -= cut_int;
            b.scheduled_principal_cents -= cut_prin;
            total_scheduled_interest_cents = (total_scheduled_interest_cents - cut_int).max(0);
            b.total_due_cents -= cut;
            b.remaining_due_cents = 0;
            b.days_past_due = 0;
            b.status = "PAID".into();
        }
        total_past_due_cents = 0;
        max_days_past_due = 0;
        bills_paid = state.bills.iter().filter(|b| b.total_due_cents > 0 && b.remaining_due_cents == 0).count();
        open_bill_count = state
            .bills
            .iter()
            .zip(ctx.bill_dates.iter())
            .filter(|(b, &(open_ymd, _))| open_ymd <= ctx.snapshot && b.remaining_due_cents > 0)
            .count();
        last_satisfied_bill_no = state
            .bills
            .iter()
            .rev()
            .find(|b| b.remaining_due_cents == 0 && b.total_due_cents > 0)
            .map(|b| b.bill_no);
    } else if matches!(
        ctx.input.billing_model,
        BillingModel::DailySimpleInterest | BillingModel::MonthlyOnBalance
    ) {
        // Issue #15 Case 1: At or past maturity, let the final bill carry any remaining DSI shortfall
        if let Some(&(_, last_due)) = ctx.bill_dates.last() {
            if last_due <= ctx.snapshot {
                let mut sum_unpaid_bill_total = 0i64;
                for b in &mut *state.bills {
                    sum_unpaid_bill_total = checked_add_i64(
                        sum_unpaid_bill_total,
                        b.remaining_due_cents,
                        "unpaidBillTotalCents",
                    )?;
                }
                let mat_payoff_ex_fees = (payoff_quote_cents - unpaid_fees_now).max(0);
                let extra_total = (mat_payoff_ex_fees - sum_unpaid_bill_total).max(0);
                if extra_total > 0 && !state.bills.is_empty() {
                    let last_idx = state.bills.len() - 1;
                    let orig_last_total = state.bills[last_idx].total_due_cents;
                    let was_paid;
                    let was_delinquent;
                    {
                        let last_bill = &mut state.bills[last_idx];
                        was_paid = last_bill.remaining_due_cents == 0;
                        was_delinquent = last_bill.days_past_due > 0;
                        last_bill.scheduled_interest_cents = checked_add_i64(
                            last_bill.scheduled_interest_cents,
                            extra_total,
                            "lastBillScheduledInterestCents",
                        )?;
                        last_bill.total_due_cents = checked_add_i64(
                            last_bill.total_due_cents,
                            extra_total,
                            "lastBillTotalDueCents",
                        )?;
                        last_bill.remaining_due_cents = checked_add_i64(
                            last_bill.remaining_due_cents,
                            extra_total,
                            "lastBillRemainingDueCents",
                        )?;
                    }
                    total_scheduled_interest_cents = checked_add_i64(
                        total_scheduled_interest_cents,
                        extra_total,
                        "totalScheduledInterestCents",
                    )?;
                    // #245 Q5 / ADR 0016 & #259: When the term's last bill was originally $0.00
                    // (early-ending schedule), judge Rule L-1 tolerance against the last non-zero
                    // bill's original total due (preserved across handoffs via `originalTotalDueCents`).
                    let opening_last_orig = ctx.input.opening.as_ref().and_then(|op| {
                        op.unpaid_bills
                            .iter()
                            .find(|ub| ub.due_date == state.bills[last_idx].due_date)
                            .and_then(|ub| ub.original_total_due_cents)
                    });
                    let base_last_total = if let Some(orig) = opening_last_orig {
                        orig.max(orig_last_total)
                    } else if orig_last_total > 0 {
                        orig_last_total
                    } else {
                        last_bill_orig_total_due.unwrap_or(orig_last_total)
                    };
                    let (eff_rem, delinq_limit) = if ctx.input.delinquency_threshold_pct_bps.is_some() {
                        (
                            super::helpers::status_remaining_of(
                                state.bills,
                                last_idx,
                                ctx.input.delinquency_threshold_pct_bps,
                                ctx.input.opening.as_ref(),
                                pmi_now,
                                Some(base_last_total),
                            ),
                            super::helpers::bill_delinquency_limit_cents(
                                0,
                                ctx.input.delinquency_threshold_pct_bps,
                                base_last_total,
                            ),
                        )
                    } else {
                        let raw_owed_last = state.bills[last_idx].remaining_due_cents.max(0);
                        // Interest since the last due date only counts apart when there is a tolerance to compare with (#282).
                        let owed_ex_pmi = if ctx.input.delinquency_threshold_cents > 0 {
                            raw_owed_last.saturating_sub(pmi_now).max(0)
                        } else {
                            raw_owed_last
                        };
                        let opening_sat = ctx.input.opening.as_ref().is_some_and(|op| {
                            op.unpaid_bills.iter().any(|ub| {
                                ub.due_date == state.bills[last_idx].due_date
                                    && ub.delinquency_satisfied == Some(true)
                                    && owed_ex_pmi <= ub.remaining_cents.max(0)
                            })
                        });
                        (
                            if opening_sat { 0 } else { owed_ex_pmi },
                            ctx.input.delinquency_threshold_cents,
                        )
                    };
                    // #244: A bill reopened by a post-maturity refund counts lateness from the
                    // refund date (`max(last_due, reopen_floor)`), matching bill classification.
                    let last_eff_due = ctx.bill_reopen_due_floor
                        .get(last_idx)
                        .and_then(|o| *o)
                        .map_or(last_due, |fl| last_due.max(fl));
                    let last_bill = &mut state.bills[last_idx];
                    if last_eff_due < ctx.snapshot && eff_rem > delinq_limit {
                        let dpd = days_between_convention(
                            last_eff_due,
                            ctx.snapshot,
                            DayCountConvention::ActualActual,
                        )
                        .max(0);
                        last_bill.days_past_due = dpd;
                        if dpd > max_days_past_due {
                            max_days_past_due = dpd;
                        }
                        let add_pd = if was_delinquent {
                            extra_total
                        } else {
                            last_bill.remaining_due_cents
                        };
                        total_past_due_cents = checked_add_i64(
                            total_past_due_cents,
                            add_pd,
                            "totalPastDueCents",
                        )?;
                        last_bill.status = if last_bill.total_paid_cents > 0 {
                            "PARTIAL".into()
                        } else {
                            "PAST_DUE".into()
                        };
                    } else if last_eff_due < ctx.snapshot {
                        last_bill.days_past_due = 0;
                        last_bill.status = if last_bill.total_paid_cents > 0 {
                            "PARTIAL".into()
                        } else {
                            "OPEN".into()
                        };
                    } else {
                        last_bill.status = if last_bill.total_paid_cents > 0 {
                            "PARTIAL".into()
                        } else {
                            "OPEN".into()
                        };
                        if next_upcoming_due_date.is_none() {
                            next_upcoming_due_date = Some(last_bill.due_date.clone());
                        }
                    }
                    if was_paid {
                        bills_paid = bills_paid.saturating_sub(1);
                        open_bill_count += 1;
                        last_satisfied_bill_no = state.bills
                            .iter()
                            .rev()
                            .find(|b| b.remaining_due_cents == 0 && b.total_due_cents > 0)
                            .map(|b| b.bill_no);
                    }
                }
            }
        }
    } else if ctx.input.billing_model == BillingModel::Amortized {
        // Issue #267: At or past maturity, when fee credits (`late_fee_credit_cents` / per-term fees under
        // `fees_count_toward_delinquency = false`) displaced principal on earlier bills, keep those earlier
        // bills' delinquency/anti-pyramiding history intact and bill any unbilled remaining principal onto
        // the final maturity bill so paying listed open bills retires the loan at $0.00.
        if let Some(&(_, last_due)) = ctx.bill_dates.last() {
            if last_due <= ctx.snapshot && !state.bills.is_empty() {
                let sum_open_prin: i64 = state
                    .bills
                    .iter()
                    .map(|b| {
                        (b.scheduled_principal_cents - b.paid_principal_cents)
                            .max(0)
                            .min(b.remaining_due_cents)
                    })
                    .fold(0i64, i64::saturating_add);
                let prin_sa = remaining_principal.saturating_add(*state.set_aside_cents);
                let io_reclass = amort.amort_io_overpaid_credit_final;
                let sum_unpaid_bill_total: i64 = state
                    .bills
                    .iter()
                    .map(|b| b.remaining_due_cents)
                    .fold(0i64, i64::saturating_add);
                let mat_payoff_ex_fees = (payoff_quote_cents - unpaid_fees_now).max(0);
                // #319 Point 5: post-maturity advances are billed onto the final maturity bill just
                // like DSI, MOB, and post-handoff AMORTIZED.
                let extra_prin = (prin_sa - io_reclass - sum_open_prin)
                    .max(0)
                    .min((mat_payoff_ex_fees - sum_unpaid_bill_total).max(0));
                if extra_prin > 0 {
                    let last_idx = state.bills.len() - 1;
                    let orig_last_total = state.bills[last_idx].total_due_cents;
                    let was_paid;
                    let was_delinquent;
                    {
                        let last_bill = &mut state.bills[last_idx];
                        was_paid = last_bill.remaining_due_cents == 0;
                        was_delinquent = last_bill.days_past_due > 0;
                        last_bill.scheduled_principal_cents = checked_add_i64(
                            last_bill.scheduled_principal_cents,
                            extra_prin,
                            "lastBillScheduledPrincipalCents",
                        )?;
                        last_bill.total_due_cents = checked_add_i64(
                            last_bill.total_due_cents,
                            extra_prin,
                            "lastBillTotalDueCents",
                        )?;
                        last_bill.remaining_due_cents = checked_add_i64(
                            last_bill.remaining_due_cents,
                            extra_prin,
                            "lastBillRemainingDueCents",
                        )?;
                    }
                    let opening_last_orig = ctx.input.opening.as_ref().and_then(|op| {
                        op.unpaid_bills
                            .iter()
                            .find(|ub| ub.due_date == state.bills[last_idx].due_date)
                            .and_then(|ub| ub.original_total_due_cents)
                    });
                    let base_last_total = if let Some(orig) = opening_last_orig {
                        orig.max(orig_last_total)
                    } else if orig_last_total > 0 {
                        orig_last_total
                    } else {
                        last_bill_orig_total_due.unwrap_or(orig_last_total)
                    };
                    let (eff_rem, delinq_limit) = if ctx.input.delinquency_threshold_pct_bps.is_some() {
                        (
                            super::helpers::status_remaining_of(
                                state.bills,
                                last_idx,
                                ctx.input.delinquency_threshold_pct_bps,
                                ctx.input.opening.as_ref(),
                                pmi_now,
                                Some(base_last_total),
                            ),
                            super::helpers::bill_delinquency_limit_cents(
                                0,
                                ctx.input.delinquency_threshold_pct_bps,
                                base_last_total,
                            ),
                        )
                    } else {
                        let raw_owed_last = state.bills[last_idx].remaining_due_cents.max(0);
                        // Interest since the last due date only counts apart when there is a tolerance to compare with (#282).
                        let owed_ex_pmi = if ctx.input.delinquency_threshold_cents > 0 {
                            raw_owed_last.saturating_sub(pmi_now).max(0)
                        } else {
                            raw_owed_last
                        };
                        let opening_sat = ctx.input.opening.as_ref().is_some_and(|op| {
                            op.unpaid_bills.iter().any(|ub| {
                                ub.due_date == state.bills[last_idx].due_date
                                    && ub.delinquency_satisfied == Some(true)
                                    && owed_ex_pmi <= ub.remaining_cents.max(0)
                            })
                        });
                        (
                            if opening_sat { 0 } else { owed_ex_pmi },
                            ctx.input.delinquency_threshold_cents,
                        )
                    };
                    let last_eff_due = ctx
                        .bill_reopen_due_floor
                        .get(last_idx)
                        .and_then(|o| *o)
                        .map_or(last_due, |fl| last_due.max(fl));
                    let last_bill = &mut state.bills[last_idx];
                    if last_eff_due < ctx.snapshot && eff_rem > delinq_limit {
                        let dpd = days_between_convention(
                            last_eff_due,
                            ctx.snapshot,
                            DayCountConvention::ActualActual,
                        )
                        .max(0);
                        last_bill.days_past_due = dpd;
                        if dpd > max_days_past_due {
                            max_days_past_due = dpd;
                        }
                        let add_pd = if was_delinquent {
                            extra_prin
                        } else {
                            last_bill.remaining_due_cents
                        };
                        total_past_due_cents = checked_add_i64(
                            total_past_due_cents,
                            add_pd,
                            "totalPastDueCents",
                        )?;
                        last_bill.status = if last_bill.total_paid_cents > 0 {
                            "PARTIAL".into()
                        } else {
                            "PAST_DUE".into()
                        };
                    } else if last_eff_due < ctx.snapshot {
                        last_bill.days_past_due = 0;
                        last_bill.status = if last_bill.total_paid_cents > 0 {
                            "PARTIAL".into()
                        } else {
                            "OPEN".into()
                        };
                    } else {
                        last_bill.status = if last_bill.total_paid_cents > 0 {
                            "PARTIAL".into()
                        } else {
                            "OPEN".into()
                        };
                        if next_upcoming_due_date.is_none() {
                            next_upcoming_due_date = Some(last_bill.due_date.clone());
                        }
                    }
                    if was_paid {
                        bills_paid = bills_paid.saturating_sub(1);
                        open_bill_count += 1;
                        last_satisfied_bill_no = state
                            .bills
                            .iter()
                            .rev()
                            .find(|b| b.remaining_due_cents == 0 && b.total_due_cents > 0)
                            .map(|b| b.bill_no);
                    }
                }
            }
        }
    }

    // #241 Q4 / ADR 0012 / ADR 0016: After maturity (term's last due date), when a bill is past due,
    // include tolerated unpaid shortfalls in `totalPastDueCents` without changing their 0 DPD / late fees.
    if !is_paid_in_full
        && ctx.bill_dates.last().is_some_and(|&(_, tld)| tld < ctx.snapshot)
    {
        if let Some(last_idx) = state.bills.iter().rposition(|b| b.total_due_cents > 0) {
            if state.bills.iter().any(|b| b.days_past_due > 0) {
                let mut mat_pd = 0i64;
                for (bi, (bill, &(_, due_ymd))) in state.bills[..=last_idx]
                    .iter()
                    .zip(ctx.bill_dates[..=last_idx].iter())
                    .enumerate()
                {
                    let eff_due_ymd = ctx
                        .bill_reopen_due_floor
                        .get(bi)
                        .and_then(|o| *o)
                        .map_or(due_ymd, |fl| due_ymd.max(fl));
                    if eff_due_ymd < ctx.snapshot && bill.remaining_due_cents > 0 {
                        mat_pd = checked_add_i64(mat_pd, bill.remaining_due_cents, "totalPastDueCents")?;
                    }
                }
                total_past_due_cents = mat_pd;
            }
        }
    }

    // Issue #67: Past due can NEVER exceed what the borrower owes to pay off the entire loan!
    if !is_paid_in_full {
        total_past_due_cents = total_past_due_cents.min(payoff_quote_cents);
    }


    Ok(ClassifyBillsOutput {
        remaining_principal,
        accrued_interest_to_snapshot_cents,
        payoff_quote_cents,
        per_diem_micro_cents,
        payoff_accrual_principal_cents,
        amort_ledger_principal_for_handoff,
        unearned_interest_paid_cents,
        is_paid_in_full,
        written_off_small_balance_cents,
        origination_fee_rebate_cents,
        unpaid_fees_now,
        fee_ledger,
        bills_paid,
        open_bill_count,
        max_days_past_due,
        total_past_due_cents,
        last_satisfied_bill_no,
        next_upcoming_due_date,
        total_paid_principal,
        total_paid_interest,
        total_paid_fees,
        total_scheduled_interest_cents,
        total_scheduled_fees_cents,
        last_bill_orig_total_due,
    })
}

pub(super) fn build_forecast_and_summary(
    ctx: &PostLoopContext<'_>,
    state: &mut PostLoopMut<'_>,
    dsi: &DsiClosingState,
    mob: &MobClosingState,
    amort: &AmortClosingState,
    cls: &mut ClassifyBillsOutput,
) -> Result<(ServicingHighlights, ServicingSummary), String> {
    // Projected payoff date & final payment given current principal, set-aside, and remaining open scheduled bills (#60, #75.2, #83, #96, #108)
    let proj_paid_off_date = *state.paid_off_date;
    let proj_set_aside_init = *state.set_aside_cents;
    let proj_closing_next_bill_int = *state.closing_next_bill_int;
    let mob_period_by_days_proj = ctx.input.partial_months.period_length_is_by_days();
    let proj_skip_rule_of = |b: &ServicingBill, last_bill_no_proj: u32| {
        (b.bill_no < last_bill_no_proj && b.total_due_cents == 0 && ctx.skipped_set.contains(&b.bill_no))
            .then(|| {
                ctx.skip_interest_rule_by_period
                    .get(&b.bill_no)
                    .copied()
                    .unwrap_or(SkipInterestRule::NextPayments)
            })
    };
    // `due_paid`: false = bills already due stay unpaid until the end (summary, #75);
    // true = bills already due are paid on `snapshot` (bill list, #108: open bills add up to exact payoff).
    // Payoff date, final payment, number of payments, and the interest and the fees in the final payment.
    type Forecast = (Option<String>, Option<i64>, u32, i64, i64);
    let project = |due_paid: bool, bills: &[ServicingBill], cls: &ClassifyBillsOutput| -> Result<Forecast, String> {
        let unpaid_future_bills: Vec<(&ServicingBill, Ymd)> = bills
            .iter()
            .zip(ctx.bill_dates.iter())
            .filter(|(b, &(_, d))| d > ctx.snapshot && b.remaining_due_cents > 0)
            .map(|(b, &(_, d))| (b, d))
            .collect();
        let last_bill_no_proj = bills.last().map_or(0, |b| b.bill_no);
        let proj_skip_rule_of = |b: &ServicingBill| proj_skip_rule_of(b, last_bill_no_proj);
        let mut proj_final_period_int: i64 = 0;
        let mut proj_final_fees: i64 = 0;
        let (proj_date_res, proj_final_res, proj_count_res) = if cls.is_paid_in_full {
            (proj_paid_off_date.map(|d| d.to_iso()), Some(0), 0u32)
        } else if cls.remaining_principal <= 0 && proj_set_aside_init <= 0 {
            let next_d = unpaid_future_bills
                .first()
                .map(|(b, _)| b.due_date.clone())
                .unwrap_or_else(|| ctx.snapshot.to_iso());
            proj_final_period_int = cls.accrued_interest_to_snapshot_cents;
            // For the bill list: what is left once bills already due are paid (nothing when they cover payoff, #127).
            let due_now: i64 = if due_paid {
                bills
                    .iter()
                    .zip(ctx.bill_dates.iter())
                    .filter(|(_, &(_, d))| d <= ctx.snapshot)
                    .map(|(b, _)| b.remaining_due_cents)
                    .sum()
            } else {
                0
            };
            let left = (cls.payoff_quote_cents - due_now).max(0);
            proj_final_fees = cls.unpaid_fees_now.min(left);
            if due_paid
                && (left == 0
                    || (unpaid_future_bills.is_empty()
                        && bills
                            .iter()
                            .zip(ctx.bill_dates.iter())
                            .any(|(b, &(_, d))| {
                                // a zeroed future bill, or a bill due today that is still open, takes what is left
                                (d > ctx.snapshot && b.total_due_cents == 0)
                                    || (d == ctx.snapshot && b.remaining_due_cents > 0)
                            })))
            {
                (None, None, 0)
            } else {
                (Some(next_d), Some(left), if left > 0 { 1 } else { 0 })
            }
        } else {
            let is_amort = ctx.input.billing_model == BillingModel::Amortized;
            let mob_due_date_proj = ctx.input.billing_model == BillingModel::MonthlyOnBalance
                && ctx.input.regular_payments_count_from == RegularPaymentCountRule::DueDate;
            let mut proj_prin = cls.remaining_principal;
            let mut proj_open_billed = if mob_due_date_proj {
                mob.mob_closing_open_billed_prin.min(proj_prin)
            } else {
                0
            };
            // Fees are paid first: a listed bill stays open by what they take beyond its own fee.
            // Fees outside the bills do that only when fees count toward delinquency.
            let mut proj_left_open = 0i64;
            let mut proj_fees_outside = if ctx.input.fees_count_toward_delinquency {
                0
            } else {
                let in_bills: i64 = bills
                    .iter()
                    .zip(ctx.bill_dates.iter())
                    .filter(|(_, &(_, d))| d <= ctx.snapshot)
                    .map(|(b, _)| (b.scheduled_fees_cents - b.paid_fees_cents).max(0))
                    .sum();
                // The own fee of a bill that was paid before it opened leaves no bill open either (#374).
                let early_bill_fees: i64 = bills
                    .iter()
                    .map(|b| fee_beyond_bill(b, (b.scheduled_fees_cents - b.paid_fees_cents).max(0)))
                    .fold(0i64, i64::saturating_add);
                (cls.unpaid_fees_now - in_bills).max(0).saturating_add(early_bill_fees)
            };
            let mut proj_set_aside = proj_set_aside_init;
            let mut proj_amort_near_payoff = amort.amort_post_near_payoff_final.is_some();
            let amort_sched_mode = is_amort && !proj_amort_near_payoff;
            let mut proj_fees = if amort_sched_mode { 0 } else { cls.unpaid_fees_now };
            let mut proj_dated_fees = if amort_sched_mode {
                ctx.dated_fees
                    .iter()
                    .filter(|df| {
                        df.effective_date <= ctx.snapshot
                            && df.waived_date.is_none_or(|w| ctx.snapshot < w)
                    })
                    .map(|df| (df.amount_cents - df.paid_cents).max(0))
                    .sum()
            } else {
                0
            };
            let mut proj_open_bill_fees = if amort_sched_mode {
                bills
                    .iter()
                    .zip(ctx.bill_dates.iter())
                    .filter(|(b, &(_, d))| d <= ctx.snapshot && b.remaining_due_cents > 0)
                    .map(|(b, _)| (b.scheduled_fees_cents - b.paid_fees_cents).max(0))
                    .sum()
            } else {
                0
            };
            let mut proj_closed_bill_fees = if amort_sched_mode {
                bills
                    .iter()
                    .filter(|b| b.remaining_due_cents == 0)
                    .map(|b| (b.scheduled_fees_cents - b.paid_fees_cents).max(0))
                    .sum()
            } else {
                0
            };
            let mut proj_opening_int = if amort_sched_mode {
                amort.amort_opening_int_remaining.max(0)
            } else {
                0
            };
            let mut proj_int_credit = if amort_sched_mode {
                amort.amort_unapplied_int_credit_final.max(0)
            } else {
                0
            };
            let proj_closed_bill_int: i64 = if amort_sched_mode {
                bills
                    .iter()
                    .filter(|b| b.remaining_due_cents == 0)
                    .map(|b| (b.scheduled_interest_cents - b.paid_interest_cents).max(0))
                    .sum()
            } else {
                0
            };
            let proj_buckets: Vec<&str> = if amort_sched_mode
                && ctx.input.allocation_strategy == AllocationStrategy::CustomOrder
                && !ctx.default_waterfall.is_empty()
            {
                ctx.default_waterfall.iter().map(|s| s.as_str()).collect()
            } else {
                vec!["FEES", "INTEREST", "PRINCIPAL"]
            };
            let proj_fees_first = proj_buckets.first() == Some(&"FEES");
            let proj_fees_before_prin = proj_buckets
                .iter()
                .position(|&b| b == "FEES")
                .is_some_and(|fp| {
                    proj_buckets
                        .iter()
                        .position(|&b| b == "PRINCIPAL")
                        .is_none_or(|pp| fp < pp)
                });
            let proj_has_fees = proj_buckets.contains(&"FEES");
            let proj_has_int = proj_buckets.contains(&"INTEREST");
            let mut proj_cursor = if ctx.input.billing_model == BillingModel::MonthlyOnBalance {
                mob.mob_closing_last_assessed.unwrap_or(ctx.snapshot)
            } else {
                ctx.snapshot
            };
            let mut proj_int = if ctx.input.billing_model == BillingModel::MonthlyOnBalance {
                // Below zero: interest forgiven in advance, a credit against the interest to come.
                checked_add_i64(mob.mob_closing_billed_unpaid_interest, proj_closing_next_bill_int, "projMobInt")?
            } else if amort_sched_mode {
                bills
                    .iter()
                    .zip(ctx.bill_dates.iter())
                    .filter(|(b, &(_, d))| d <= ctx.snapshot && b.remaining_due_cents > 0)
                    .map(|(b, _)| (b.scheduled_interest_cents - b.paid_interest_cents).max(0))
                    .sum()
            } else if is_amort {
                // `AT_END` interest waits for the final payment rather than the next regular payment (#108).
                (cls.accrued_interest_to_snapshot_cents - ctx.closing_at_end_int).max(0)
            } else {
                dsi.dsi_unpaid_interest - ctx.closing_at_end_int
            };
            let mut proj_end = if amort_sched_mode {
                checked_add_i64(
                    checked_add_i64(ctx.closing_at_end_int, proj_closed_bill_int, "projAmortClosedInt")?,
                    amort.amort_fee_pushed_int_final,
                    "projAmortFeePushedInt",
                )?
            } else {
                ctx.closing_at_end_int
            };
            // Daily and monthly payments follow the loan's own order.
            let pay_order: Vec<&str> = if ctx.input.allocation_strategy == AllocationStrategy::CustomOrder
                && !ctx.default_waterfall.is_empty()
            {
                ctx.default_waterfall.iter().map(|s| s.as_str()).collect()
            } else {
                vec!["FEES", "INTEREST", "PRINCIPAL"]
            };
            let pay = |mut rem: i64, fees: &mut i64, int: &mut i64, prin: &mut i64, aside: &mut i64, end: &mut i64| {
                for bucket in &pay_order {
                    let owed: &mut [&mut i64] = match *bucket {
                        "FEES" => &mut [&mut *fees],
                        "INTEREST" => &mut [&mut *int],
                        _ => &mut [&mut *prin, &mut *aside],
                    };
                    for o in owed.iter_mut() {
                        let part = rem.min((**o).max(0));
                        **o -= part;
                        rem -= part;
                    }
                }
                *end -= rem.min(*end);
            };
            // The fee of a bill to come is owed once the bill opens (`AMORTIZED`: comes due).
            let mut fees_to_come = bills
                .iter()
                .zip(ctx.bill_dates.iter())
                .filter(|(_, &(_, d))| d > ctx.snapshot)
                .map(|(b, &(open, d))| {
                    let fee = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                    (if is_amort { d } else { open }, d, fee)
                })
                .peekable();
            let mut pay_now_initial = 0i64;
            let mob_prin_before_due_paid = proj_prin;
            let mob_open_billed_before_due_paid = proj_open_billed;
            let mut mob_due_paid_unbilled_drop = 0i64;
            #[allow(clippy::too_many_arguments)]
            let amort_apply_regular = |amt: i64,
                                       mut b_f_rem: i64,
                                       mut b_i_rem: i64,
                                       mut b_p_rem: i64,
                                       p_dated_fees: &mut i64,
                                       p_open_fees: &mut i64,
                                       p_closed_fees: &mut i64,
                                       p_opening_int: &mut i64,
                                       p_int_credit: &mut i64,
                                       p_int: &mut i64,
                                       p_end: &mut i64,
                                       p_prin: &mut i64,
                                       p_set_aside: &mut i64,
                                       is_future_bill: bool| {
                let mut rem = amt;
                let mut pf_dated = 0i64;
                if proj_fees_first {
                    pf_dated = rem.min(*p_dated_fees);
                    rem -= pf_dated;
                    *p_dated_fees -= pf_dated;
                }
                if proj_has_int && *p_opening_int > 0 && rem > 0 {
                    let pi_open = rem.min(*p_opening_int);
                    rem -= pi_open;
                    *p_opening_int -= pi_open;
                }
                if *p_int_credit > 0 {
                    let cr = (*p_int_credit).min(b_i_rem);
                    b_i_rem -= cr;
                    if !is_future_bill {
                        *p_int = (*p_int - cr).max(0);
                    }
                    b_p_rem += cr;
                    *p_int_credit -= cr;
                }
                let mut bill_inst_rem = amt;
                for &bucket in &proj_buckets {
                    match bucket {
                        "FEES" => {
                            if !proj_fees_first && proj_fees_before_prin {
                                let pf_d = rem.min(*p_dated_fees);
                                rem -= pf_d;
                                *p_dated_fees -= pf_d;
                                pf_dated += pf_d;
                            }
                            let pf = rem.min(b_f_rem);
                            rem -= pf;
                            b_f_rem -= pf;
                            if !is_future_bill {
                                *p_open_fees = (*p_open_fees - pf).max(0);
                            }
                            bill_inst_rem = (bill_inst_rem - pf).max(0);
                        }
                        "INTEREST" => {
                            let cap = if ctx.input.fees_count_toward_delinquency {
                                b_i_rem
                            } else {
                                b_i_rem.min(bill_inst_rem)
                            };
                            let pi = rem.min(cap);
                            rem -= pi;
                            b_i_rem -= pi;
                            if !is_future_bill {
                                *p_int = (*p_int - pi).max(0);
                            }
                            bill_inst_rem = (bill_inst_rem - pi).max(0);
                        }
                        "PRINCIPAL" => {
                            let cap = if ctx.input.fees_count_toward_delinquency {
                                b_p_rem
                            } else {
                                b_p_rem.min(bill_inst_rem)
                            };
                            let pp = rem.min(cap);
                            rem -= pp;
                            b_p_rem -= pp;
                            *p_set_aside -= (pp - *p_prin).clamp(0, *p_set_aside);
                            *p_prin = (*p_prin - pp).max(0);
                            bill_inst_rem = (bill_inst_rem - pp).max(0);
                        }
                        _ => {}
                    }
                }
                if pf_dated > 0 && !ctx.input.fees_count_toward_delinquency {
                    let take = pf_dated.min(amt);
                    let ci = take.min(b_i_rem);
                    b_i_rem -= ci;
                    if !is_future_bill {
                        *p_int = (*p_int - ci).max(0);
                    }
                    // Retain pushed-out interest so the final bill still collects it (#119.2).
                    *p_end += ci;
                }
                if b_i_rem > 0 {
                    if !is_future_bill {
                        *p_int = (*p_int - b_i_rem).max(0);
                    }
                    *p_end += b_i_rem;
                }
                if b_f_rem > 0 {
                    if !is_future_bill {
                        *p_open_fees = (*p_open_fees - b_f_rem).max(0);
                    }
                    *p_closed_fees += b_f_rem;
                }
                if rem > 0 && ctx.input.convert_excess_to_principal {
                    let ex = rem.min(*p_prin);
                    rem -= ex;
                    *p_prin -= ex;
                }
                if !proj_fees_first && !proj_fees_before_prin && rem > 0 && proj_has_fees {
                    let pf2 = rem.min(*p_dated_fees);
                    *p_dated_fees -= pf2;
                    rem -= pf2;
                }
                rem
            };
            let mut proj_spill_cash = 0i64;
            if due_paid && amort_sched_mode {
                let due_open: Vec<(i64, i64, i64, i64)> = bills
                    .iter()
                    .zip(ctx.bill_dates.iter())
                    .filter(|(b, &(_, d))| d <= ctx.snapshot && b.remaining_due_cents > 0)
                    .map(|(b, _)| {
                        (
                            b.remaining_due_cents,
                            (b.scheduled_fees_cents - b.paid_fees_cents).max(0),
                            (b.scheduled_interest_cents - b.paid_interest_cents).max(0),
                            (b.scheduled_principal_cents - b.paid_principal_cents).max(0),
                        )
                    })
                    .collect();
                let def_at_snap = bills
                    .iter()
                    .zip(ctx.bill_dates.iter())
                    .enumerate()
                    .rev()
                    .find(|(_, (_, &(_, bd)))| bd <= ctx.snapshot)
                    .map(|(idx, _)| {
                        ctx.deferred_carried_after.get(idx).copied().unwrap_or(0)
                            + ctx.next_bill_carried_after.get(idx).copied().unwrap_or(0)
                            + ctx.at_end_carried_after.get(idx).copied().unwrap_or(0)
                    })
                    .unwrap_or(ctx.opening_deferred_int + ctx.opening_next_bill_int + ctx.opening_at_end_int);
                let (pp_snap_prepaid, pp_snap_extra, _) = eval_opening_prepaid_periods(
                    ctx.opening_prepaid_periods,
                    ctx.opening_prepaid_io,
                    ctx.snapshot,
                    ctx.schedule_start,
                    ctx.principal_moves,
                    ctx.bal_mods_as_of_snapshot,
                    ctx.amort_refund_moves,
                    ctx.effective_base_rate_m,
                    ctx.rate_overrides_m,
                    ctx.input.convention,
                    ctx.input.rounding_mode,
                    ctx.effective_anchor_opt,
                    ctx.anchor_schedule,
                    ctx.ppy_u32,
                )?;
                let unearned_after_snap: i64 = bills
                    .iter()
                    .zip(ctx.bill_dates.iter())
                    .filter(|(_, &(_, bd))| bd > ctx.snapshot)
                    .map(|(bb, _)| bb.paid_interest_cents)
                    .sum::<i64>()
                    .saturating_add(amort.amort_io_overpaid_credit_final)
                    .saturating_add(pp_snap_prepaid);
                let snap_stub_earned = amort.amort_closing_stub_earned.unwrap_or(0);
                let proj_has_prin = proj_buckets.contains(&"PRINCIPAL");
                let future_open_prin: i64 = bills
                    .iter()
                    .zip(ctx.bill_dates.iter())
                    .filter(|(_, &(_, d))| d > ctx.snapshot)
                    .map(|(b, _)| (b.scheduled_principal_cents - b.paid_principal_cents).max(0))
                    .fold(0i64, i64::saturating_add);
                let mut rem_due_open_prin: i64 = due_open.iter().map(|&(_, _, _, p)| p).sum();
                for (amt, b_f_rem, b_i_rem, b_p_rem) in due_open {
                    let cur_covered_prin = rem_due_open_prin;
                    rem_due_open_prin = (rem_due_open_prin - b_p_rem).max(0);
                    pay_now_initial += amt;
                    if proj_amort_near_payoff {
                        pay(amt, &mut proj_fees, &mut proj_int, &mut proj_prin, &mut proj_set_aside, &mut proj_end);
                        continue;
                    }
                    let def_off = def_at_snap.min(unearned_after_snap);
                    let excess_prepaid = unearned_after_snap - def_off;
                    let raw_int_signed = proj_int
                        + proj_opening_int
                        + proj_end
                        + (def_at_snap - def_off)
                        + pp_snap_extra
                        + snap_stub_earned
                        - proj_int_credit;
                    let raw_int_all = raw_int_signed.max(0);
                    let excess_cr = (-raw_int_signed).max(0);
                    let all_fees_now = proj_dated_fees + proj_open_bill_fees + proj_closed_bill_fees;
                    let gross_owed = proj_prin + proj_set_aside + all_fees_now + raw_int_all;
                    let amort_payoff_pre = (gross_owed - excess_prepaid).max(0);
                    let applied_cr = excess_cr.min((amort_payoff_pre - all_fees_now).max(0));
                    let amort_payoff_pre_reb = (amort_payoff_pre - applied_cr).max(0);
                    let reb_at_snap = if amort_payoff_pre_reb > 0
                        && ctx.input.origination_fee_rebate_method != OriginationFeeRebateMethod::None
                        && ctx.input.origination_fee_cents > 0
                    {
                        calc_origination_fee_rebate(
                            ctx.input,
                            ctx.start,
                            ctx.bill_dates.iter().map(|&(_, d)| d),
                            ctx.snapshot,
                        )?
                        .min(amort_payoff_pre_reb)
                    } else {
                        0
                    };
                    let amort_payoff_now = (amort_payoff_pre_reb - reb_at_snap).max(0);
                    let eff_rem_prin_now = (proj_prin - excess_prepaid).max(0);
                    let np_need_now = checked_add_i64(eff_rem_prin_now, proj_set_aside, "projDuePaidNpNeed")?;
                    let pays_all_snap = proj_has_prin
                        && (proj_has_int || raw_int_all <= 0)
                        && (proj_has_fees || all_fees_now == 0);
                    if pays_all_snap && amort_payoff_now > 0 && amt >= amort_payoff_now {
                        proj_prin = 0;
                        proj_set_aside = 0;
                        proj_fees = 0;
                        proj_dated_fees = 0;
                        proj_open_bill_fees = 0;
                        proj_closed_bill_fees = 0;
                        proj_int = 0;
                        proj_opening_int = 0;
                        proj_end = 0;
                        proj_int_credit = 0;
                        break;
                    } else if proj_has_prin
                        && eff_rem_prin_now > 0
                        && amt >= np_need_now
                        && (cur_covered_prin >= np_need_now
                            || (rem_due_open_prin == 0 && future_open_prin == 0))
                    {
                        let mut rem = amt;
                        let mut fees_left = all_fees_now;
                        let mut int_left = (raw_int_all - excess_prepaid).max(0);
                        // `AT_END` interest comes after principal and set-aside and bears no interest (#128).
                        let mut end_left = ctx.bill_dates
                            .iter()
                            .rposition(|&(_, bd)| bd <= ctx.snapshot)
                            .map_or(ctx.opening_at_end_int, |li| ctx.at_end_carried_after.get(li).copied().unwrap_or(0))
                            .min(int_left);
                        int_left -= end_left;
                        for owed in [
                            &mut fees_left,
                            &mut int_left,
                            &mut proj_prin,
                            &mut proj_set_aside,
                            &mut end_left,
                        ] {
                            let part = rem.min(*owed);
                            *owed -= part;
                            rem -= part;
                        }
                        proj_fees = fees_left;
                        proj_dated_fees = 0;
                        proj_open_bill_fees = 0;
                        proj_closed_bill_fees = 0;
                        proj_int = int_left;
                        proj_opening_int = 0;
                        proj_end = end_left;
                        proj_int_credit = 0;
                        proj_amort_near_payoff = true;
                        proj_cursor = ctx.snapshot;
                    } else {
                        let rem_left = amort_apply_regular(
                            amt,
                            b_f_rem,
                            b_i_rem,
                            b_p_rem,
                            &mut proj_dated_fees,
                            &mut proj_open_bill_fees,
                            &mut proj_closed_bill_fees,
                            &mut proj_opening_int,
                            &mut proj_int_credit,
                            &mut proj_int,
                            &mut proj_end,
                            &mut proj_prin,
                            &mut proj_set_aside,
                            false,
                        );
                        if !ctx.input.convert_excess_to_principal && rem_left > 0 {
                            proj_spill_cash = checked_add_i64(proj_spill_cash, rem_left, "projSpillCash")?;
                        }
                    }
                }
            } else if due_paid {
                let pay_now: i64 = bills
                    .iter()
                    .zip(ctx.bill_dates.iter())
                    .filter(|(_, &(_, d))| d <= ctx.snapshot)
                    .map(|(b, _)| b.remaining_due_cents)
                    .sum();
                pay_now_initial = pay_now;
                if pay_now > 0 && pay_now < cls.payoff_quote_cents {
                    while let Some((_, _, fee)) = fees_to_come.next_if(|&(from, ..)| from <= ctx.snapshot) {
                        proj_fees = checked_add_i64(proj_fees, fee, "projFees")?;
                    }
                }
                // As for a payment: money set aside bears no interest, so the month ends once the rest is paid (#280, #296).
                if ctx.input.billing_model == BillingModel::MonthlyOnBalance
                    && pay_now > 0
                    && ctx.snapshot > proj_cursor
                    && proj_prin > 0
                    && cash_to_clear_principal(
                        &["FEES", "INTEREST", "PRINCIPAL"],
                        proj_fees,
                        proj_int,
                        proj_prin,
                    )
                    .is_some_and(|need| pay_now >= need)
                {
                    proj_int = checked_add_i64(
                        proj_int,
                        mob.mob_closing_stub_interest,
                        "projMobDuePaidStub",
                    )?;
                    proj_cursor = ctx.snapshot;
                }
                if ctx.input.billing_model == BillingModel::Amortized
                    && !proj_amort_near_payoff
                    && proj_prin > 0
                    && pay_now >= proj_prin
                    && pay_now < proj_fees + proj_int + proj_prin
                {
                    proj_amort_near_payoff = true;
                    proj_cursor = ctx.snapshot;
                }
                let fees_before = proj_fees;
                pay(pay_now, &mut proj_fees, &mut proj_int, &mut proj_prin, &mut proj_set_aside, &mut proj_end);
                let mob_due_paid_prin = mob_prin_before_due_paid - proj_prin;
                mob_due_paid_unbilled_drop = mob_due_paid_prin;
                if mob_due_date_proj {
                    proj_open_billed = (proj_open_billed - mob_due_paid_prin).max(0).min(proj_prin);
                    mob_due_paid_unbilled_drop = mob_unbilled_principal(mob_prin_before_due_paid, mob_open_billed_before_due_paid)
                        .saturating_sub(mob_unbilled_principal(proj_prin, proj_open_billed));
                    let own_fees: i64 = bills
                        .iter()
                        .zip(ctx.bill_dates.iter())
                        .filter(|(b, &(_, d))| d <= ctx.snapshot && b.remaining_due_cents > 0)
                        .map(|(b, _)| (b.scheduled_fees_cents - b.paid_fees_cents).max(0))
                        .sum();
                    let outside = proj_fees_outside.min(fees_before.saturating_sub(proj_fees));
                    let own_paid = fees_before.saturating_sub(proj_fees).saturating_sub(outside);
                    proj_left_open = own_paid.saturating_sub(own_fees).max(0);
                    proj_fees_outside = proj_fees_outside
                        .saturating_add(own_fees.saturating_sub(own_paid).clamp(0, pay_now_initial.min(own_fees)))
                        .saturating_sub(outside);
                }
            }
            // A past-due payment applied on `snapshot` terminates the current PER_PAYMENT DSI stretch (#108).
            // Under KEEP_FRACTION, retain the fractional cent while unpaid interest remains.
            let mut proj_dsi_carry = if due_paid
                && pay_now_initial > 0
                && (ctx.input.interest_rounding_rule != DsiInterestRoundingRule::KeepFraction
                    || proj_int <= 0)
            {
                None
            } else {
                dsi.dsi_closing_carry
            };
            // On non-additive THIRTY_360_US with PER_PAYMENT DSI and no payment on `snapshot`,
            // continue straight from the unsplit stretch origin so Feb EOM / 31st never adds a phantom day (#108).
            if ctx.input.billing_model == BillingModel::DailySimpleInterest
                && ctx.input.interest_rounding_rule == DsiInterestRoundingRule::PerPayment
                && ctx.input.convention == DayCountConvention::Thirty360Us
                && !(due_paid && pay_now_initial > 0)
            {
                if let Some((orig_d, orig_ui, orig_carry)) = dsi.dsi_closing_stretch_origin {
                    proj_cursor = orig_d;
                    proj_int = orig_ui;
                    proj_dsi_carry = orig_carry;
                }
            }
            // Issue #145 Small #4 & #17: In AMORTIZED post-near-payoff mode, continue from `np_d`
            // without splitting the stub at `snapshot` so projected due bills never drift by 1¢.
            if ctx.input.billing_model == BillingModel::Amortized && !(due_paid && pay_now_initial > 0) {
                if let Some((np_d, _, np_int)) = amort.amort_post_near_payoff_final {
                    proj_cursor = np_d;
                    // Below zero: an interest credit larger than the interest so far.
                    proj_int = np_int.saturating_sub(ctx.closing_at_end_int);
                }
            }
            let mut proj_wbp_state = dsi.dsi_wbp_closing_state.clone();
            let proj_wbp_due_dates: Vec<Ymd> = ctx.bill_dates.iter().map(|&(_, d)| d).collect();
            let mut proj_count = 0u32;
            let mut proj_date: Option<String> = None;
            let mut proj_final: Option<i64> = None;
            // Include future skipped bills (for interest rule) and all future MOB bills (even prepaid $0 bills,
            // because MOB still assesses interest on their due dates!) (#108, #69).
            struct FutureProjItem {
                bill_idx: usize,
                due_d: Ymd,
                pmt_c: i64,
                anc: u8,
                sched_rem_f: i64,
                sched_rem_i: i64,
                sched_rem_p: i64,
                skip: Option<SkipInterestRule>,
            }
            let last_nz_future_due = bills
                .iter()
                .zip(ctx.bill_dates.iter())
                .rev()
                .find(|(b, &(_, d))| d > ctx.snapshot && b.total_due_cents > 0)
                .map(|(_, &(_, d))| d);
            let future_sched: Vec<FutureProjItem> = bills
                .iter()
                .zip(ctx.bill_dates.iter())
                .enumerate()
                .filter(|(_, (b, &(_, d)))| {
                    d > ctx.snapshot
                        && (b.remaining_due_cents > 0
                            || proj_skip_rule_of(b).is_some()
                            || (ctx.input.billing_model == BillingModel::MonthlyOnBalance
                                && (b.total_due_cents > 0
                                    || last_nz_future_due.is_some_and(|ld| d < ld)
                                    || (ctx.reopened_on_any.is_some() && b.opening_balance_cents > 0))
                                && d > mob.mob_closing_last_assessed.unwrap_or(ctx.snapshot)))
                })
                .map(|(idx, (b, &(_, d)))| FutureProjItem {
                    bill_idx: idx,
                    due_d: d,
                    pmt_c: b.remaining_due_cents,
                    anc: ctx.period_anchor_days
                        .get(idx)
                        .copied()
                        .unwrap_or(ctx.effective_first_anchor),
                    sched_rem_f: (b.scheduled_fees_cents - b.paid_fees_cents).max(0),
                    sched_rem_i: (b.scheduled_interest_cents - b.paid_interest_cents).max(0),
                    sched_rem_p: (b.scheduled_principal_cents - b.paid_principal_cents).max(0),
                    skip: proj_skip_rule_of(b),
                })
                .collect();
            // A skipped bill after it never collects what is left.
            let last_sched_idx = future_sched.iter().rposition(|f| f.skip.is_none()).unwrap_or(0);
            for (i, item) in future_sched.iter().enumerate() {
                let &FutureProjItem {
                    bill_idx,
                    due_d,
                    pmt_c,
                    anc,
                    sched_rem_f,
                    sched_rem_i,
                    sched_rem_p,
                    skip,
                } = item;
                if proj_prin <= 0
                    && proj_set_aside <= 0
                    && proj_int <= 0
                    && proj_fees <= 0
                    && proj_end <= 0
                    && proj_opening_int <= 0
                    && proj_dated_fees <= 0
                    && proj_open_bill_fees <= 0
                    && proj_closed_bill_fees <= 0
                {
                    break;
                }
                let anc_opt = if ctx.use_anchor_for_conv { Some(anc) } else { None };
                // Daily interest runs straight through a skipped due date: THIRTY_360_US days don't add up when split there.
                if ctx.input.billing_model == BillingModel::DailySimpleInterest
                    && ctx.input.interest_rounding_rule == DsiInterestRoundingRule::PerPayment
                    && matches!(skip, Some(SkipInterestRule::NextPayments | SkipInterestRule::NextBill))
                {
                    continue;
                }
                let pf = ctx.period_freqs
                    .get(bill_idx)
                    .copied()
                    .unwrap_or(ctx.active_freq);
                let pf_ppy = pf.periods_per_year_u32();
                // Sweep fix: In DSI/AMORTIZED post-near-payoff mode, split at `p_start` before a `WAIVED`/`AT_END`
                // skip period so interest earned prior to `p_start` (e.g. from a paid-ahead bill) is never lost or
                // misclassified as skipped-period interest, and clear exact carry entering the skipped period.
                if (!is_amort || proj_amort_near_payoff)
                    && ctx.input.billing_model != BillingModel::MonthlyOnBalance
                    && matches!(skip, Some(SkipInterestRule::Waived | SkipInterestRule::AtEnd))
                {
                    let p_start = Ymd::parse(&bills[bill_idx].period_start).unwrap_or(proj_cursor);
                    if p_start > proj_cursor && proj_prin > 0 {
                        let pre_int = if ctx.input.billing_model == BillingModel::Amortized {
                            accrue_across_rates_and_anchors(
                                proj_prin,
                                proj_cursor,
                                p_start,
                                ctx.effective_base_rate_m,
                                ctx.rate_overrides_m,
                                ctx.input.convention,
                                ctx.input.rounding_mode,
                                Some(anc),
                                ctx.anchor_schedule,
                                pf_ppy,
                                None,
                                None,
                            )?
                            .0
                        } else if ctx.input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod {
                            let wbp = proj_wbp_state.get_or_insert_with(WithinBillingPeriodAccrual::new);
                            accrue_within_billing_period(
                                proj_prin,
                                proj_cursor,
                                p_start,
                                ctx.effective_base_rate_m,
                                ctx.rate_overrides_m,
                                ctx.input.convention,
                                ctx.input.rounding_mode,
                                anc,
                                ctx.anchor_schedule,
                                pf_ppy,
                                &proj_wbp_due_dates,
                                wbp,
                                None,
                                None,
                            )?
                            .0
                        } else {
                            let carry_in = proj_dsi_carry.take();
                            accrue_across_rates_and_anchors_with_carry(
                                proj_prin,
                                proj_cursor,
                                p_start,
                                ctx.effective_base_rate_m,
                                ctx.rate_overrides_m,
                                ctx.input.convention,
                                ctx.input.rounding_mode,
                                anc_opt,
                                ctx.anchor_schedule,
                                pf_ppy,
                                carry_in,
                                None,
                                None,
                            )?
                            .0
                        };
                        proj_int = checked_add_i64(proj_int, pre_int, "projPreSkipInt")?;
                        proj_cursor = p_start;
                    }
                    if p_start >= proj_cursor {
                        proj_dsi_carry = None;
                    }
                }
                let period_int = if ctx.input.billing_model == BillingModel::Amortized
                    && !proj_amort_near_payoff
                {
                    sched_rem_i
                } else if ctx.input.billing_model == BillingModel::Amortized {
                    if due_d > proj_cursor && proj_prin > 0 {
                        accrue_across_rates_and_anchors(
                            proj_prin,
                            proj_cursor,
                            due_d,
                            ctx.effective_base_rate_m,
                            ctx.rate_overrides_m,
                            ctx.input.convention,
                            ctx.input.rounding_mode,
                            Some(anc),
                            ctx.anchor_schedule,
                            pf_ppy,
                            None,
                            None,
                        )?
                        .0
                    } else {
                        0
                    }
                } else if ctx.input.billing_model == BillingModel::MonthlyOnBalance {
                    let mob_proj_basis = if mob_due_date_proj {
                        mob_unbilled_principal(proj_prin, proj_open_billed)
                    } else {
                        proj_prin
                    };
                    // A bill already assessed before a later DUE_DATE move must not be charged again (#313 Point 5).
                    if mob_proj_basis <= 0
                        || due_d <= proj_cursor
                        || bill_idx < mob.mob_closing_next_bill_idx
                    {
                        0
                    } else {
                        let forced_by_days = ctx.mob_forced_by_days.contains(&bills[bill_idx].bill_no);
                        let has_open_mob_deltas = i == 0
                            && ctx.opening_parsed.as_ref().is_some_and(|po| {
                                if po.op.current_period_split_deltas.is_empty() {
                                    return false;
                                }
                                let anchor = ctx
                                    .opening_charged_through
                                    .or(po.current_period_start)
                                    .unwrap_or(ctx.schedule_start);
                                if proj_cursor != anchor
                                    || ctx.rate_timeline.has_suspension_in(anchor, po.as_of)
                                    || ctx
                                        .rate_overrides_m
                                        .iter()
                                        .any(|&(rd, _)| rd > anchor && rd <= po.as_of)
                                {
                                    return false;
                                }
                                po.op.current_period_split_deltas.iter().any(|item| {
                                    Ymd::parse(&item.date).is_some_and(|d| {
                                        d > anchor && d <= po.as_of && item.delta_cents != 0
                                    })
                                })
                            });
                        let mob_i0_mods: Vec<(Ymd, i64)> = if i == 0 && ctx.snapshot > proj_cursor && ctx.snapshot < due_d {
                            let mut v: Vec<(Ymd, i64)> = ctx
                                .principal_moves
                                .iter()
                                .copied()
                                .filter(|&(d, a)| a != 0 && d > proj_cursor && d <= ctx.snapshot)
                                .collect();
                            if due_paid && mob_due_paid_unbilled_drop > 0 {
                                if ctx.input.partial_months.extra_principal_is_by_days() {
                                    v.push((ctx.snapshot, -mob_due_paid_unbilled_drop));
                                } else {
                                    let mut pos_split = 0i64;
                                    for &(md, a) in &v {
                                        if md == ctx.snapshot {
                                            pos_split = (pos_split + a).max(0);
                                        }
                                    }
                                    let offset = mob_due_paid_unbilled_drop.min(pos_split);
                                    if offset > 0 {
                                        v.push((ctx.snapshot, -offset));
                                    }
                                }
                            }
                            net_dated_deltas(v, "projMobNetModCents")?
                        } else {
                            Vec::new()
                        };
                        let open_mob_split_proj = if i == 0 && !has_open_mob_deltas {
                            ctx.opening_parsed.as_ref().and_then(|po| {
                                let sd = Ymd::parse(po.op.current_period_split_date.as_deref()?)?;
                                let pre_int = po.op.current_period_pre_split_interest_cents?;
                                let anchor = ctx.opening_charged_through.or(po.current_period_start).unwrap_or(ctx.schedule_start);
                                (proj_cursor == anchor && sd >= proj_cursor && sd <= due_d).then_some((
                                    sd,
                                    pre_int,
                                    po.op.current_period_pre_split_whole_share_interest_cents,
                                    po.op.scheduled_principal_cents,
                                    po.op.current_period_stub_principal_cents,
                                ))
                            })
                        } else {
                            None
                        };
                        let b_ps = Ymd::parse(&bills[bill_idx].period_start).unwrap_or(proj_cursor);
                        let sm_pair = ctx.period_sm_pairs.get(bill_idx).copied().unwrap_or(ctx.active_sm_pair);
                        let waived_in_period = ctx.waived_skip_intervals
                            .iter()
                            .any(|&(a, b)| a < due_d && b > proj_cursor);
                        compute_mob_projected_period_interest(MobProjectedPeriodParams {
                            from_d: proj_cursor,
                            due_d,
                            bill_period_start: b_ps,
                            end_prin: mob_proj_basis,
                            mods: mob_i0_mods,
                            open_split: open_mob_split_proj,
                            pf,
                            anc,
                            sm_pair,
                            anc_opt,
                            anchor_schedule: ctx.anchor_schedule,
                            forced_by_days,
                            waived_in_period,
                            mob_period_by_days: mob_period_by_days_proj,
                            extra_prin_by_days: ctx.input.partial_months.extra_principal_is_by_days(),
                            rate_timeline: ctx.rate_timeline,
                            rate_overrides_m: ctx.rate_overrides_m,
                            effective_base_rate_m: ctx.effective_base_rate_m,
                            convention: ctx.input.convention,
                            rounding_mode: ctx.input.rounding_mode,
                        })?
                    }
                } else if due_d > proj_cursor && proj_prin > 0 {
                    if ctx.input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod {
                        let wbp = proj_wbp_state.get_or_insert_with(WithinBillingPeriodAccrual::new);
                        let (acc, _) = accrue_within_billing_period(
                            proj_prin,
                            proj_cursor,
                            due_d,
                            ctx.effective_base_rate_m,
                            ctx.rate_overrides_m,
                            ctx.input.convention,
                            ctx.input.rounding_mode,
                            anc,
                            ctx.anchor_schedule,
                            pf_ppy,
                            &proj_wbp_due_dates,
                            wbp,
                            None,
                            None,
                        )?;
                        acc
                    } else {
                        let carry_in = proj_dsi_carry.take();
                        let (acc, _, carry_out) = accrue_across_rates_and_anchors_with_carry(
                            proj_prin,
                            proj_cursor,
                            due_d,
                            ctx.effective_base_rate_m,
                            ctx.rate_overrides_m,
                            ctx.input.convention,
                            ctx.input.rounding_mode,
                            anc_opt,
                            ctx.anchor_schedule,
                            pf_ppy,
                            carry_in,
                            None,
                            None,
                        )?;
                        // No payment on a skipped due date: the exact fraction runs on to the next bill (#123).
                        // Under KEEP_FRACTION, carry the exact fraction on regular bills too until unpaid interest clears.
                        if matches!(
                            skip,
                            Some(SkipInterestRule::NextPayments | SkipInterestRule::NextBill)
                        ) || (ctx.input.interest_rounding_rule == DsiInterestRoundingRule::KeepFraction
                            && !matches!(skip, Some(SkipInterestRule::Waived | SkipInterestRule::AtEnd)))
                        {
                            proj_dsi_carry = carry_out;
                        } else if matches!(skip, Some(SkipInterestRule::Waived | SkipInterestRule::AtEnd)) {
                            proj_dsi_carry = None;
                        }
                        acc
                    }
                } else {
                    0
                };
                if let Some(rule) = skip {
                    match rule {
                        SkipInterestRule::Waived => {}
                        SkipInterestRule::AtEnd => {
                            proj_end = checked_add_i64(proj_end, period_int, "projAtEndInt")?;
                        }
                        _ => {
                            proj_int = checked_add_i64(proj_int, period_int, "projInt")?;
                        }
                    }
                    proj_cursor = due_d;
                    continue;
                }
                let mut fees_not_due = 0i64;
                while let Some((_, d, fee)) = fees_to_come.next_if(|&(from, ..)| from <= due_d) {
                    if !is_amort || proj_amort_near_payoff {
                        proj_fees = checked_add_i64(proj_fees, fee, "projFees")?;
                        fees_not_due += if d > due_d { fee } else { 0 };
                    }
                }
                if is_amort && !proj_amort_near_payoff {
                    // #357: Recompute non-skipped IO period interest when `due_paid` changed `proj_prin`
                    // relative to `cls.remaining_principal`: full period if `p_start >= snapshot`,
                    // or split at `snapshot` if the period straddles `snapshot` (`p_start < snapshot < due_d`).
                    let p_start = Ymd::parse(&bills[bill_idx].period_start).unwrap_or(proj_cursor);
                    let eff_sched_rem_i = if skip.is_none()
                        && ctx.is_io_bill.get(bill_idx).copied().unwrap_or(false)
                        && proj_prin != cls.remaining_principal
                        && due_d > ctx.snapshot
                    {
                        let recomputed = if p_start >= ctx.snapshot {
                            if due_d > p_start && proj_prin > 0 {
                                accrue_across_rates_and_anchors(
                                    proj_prin,
                                    p_start,
                                    due_d,
                                    ctx.effective_base_rate_m,
                                    ctx.rate_overrides_m,
                                    ctx.input.convention,
                                    ctx.input.rounding_mode,
                                    Some(anc),
                                    ctx.anchor_schedule,
                                    pf_ppy,
                                    None,
                                    None,
                                )?
                                .0
                            } else {
                                0
                            }
                        } else {
                            let pre_prin = bills[bill_idx].opening_balance_cents.max(0);
                            let pre_i = if pre_prin > 0 && ctx.snapshot > p_start {
                                accrue_across_rates_and_anchors(
                                    pre_prin,
                                    p_start,
                                    ctx.snapshot,
                                    ctx.effective_base_rate_m,
                                    ctx.rate_overrides_m,
                                    ctx.input.convention,
                                    ctx.input.rounding_mode,
                                    Some(anc),
                                    ctx.anchor_schedule,
                                    pf_ppy,
                                    None,
                                    None,
                                )?
                                .0
                            } else {
                                0
                            };
                            let post_i = if proj_prin > 0 {
                                accrue_across_rates_and_anchors(
                                    proj_prin,
                                    ctx.snapshot,
                                    due_d,
                                    ctx.effective_base_rate_m,
                                    ctx.rate_overrides_m,
                                    ctx.input.convention,
                                    ctx.input.rounding_mode,
                                    Some(anc),
                                    ctx.anchor_schedule,
                                    pf_ppy,
                                    None,
                                    None,
                                )?
                                .0
                            } else {
                                0
                            };
                            checked_add_i64(pre_i, post_i, "projStraddleIoInt")?
                        };
                        let net = (recomputed - bills[bill_idx].paid_interest_cents).max(0);
                        if proj_prin < cls.remaining_principal {
                            net.min(sched_rem_i)
                        } else {
                            net
                        }
                    } else {
                        sched_rem_i
                    };
                    let period_int = eff_sched_rem_i;
                    let def_at = ctx.deferred_carried_after.get(bill_idx).copied().unwrap_or(0)
                        + ctx.next_bill_carried_after.get(bill_idx).copied().unwrap_or(0)
                        + ctx.at_end_carried_after.get(bill_idx).copied().unwrap_or(0);
                    let (pp_due_prepaid, pp_due_extra, _) = eval_opening_prepaid_periods(
                        ctx.opening_prepaid_periods,
                        ctx.opening_prepaid_io,
                        due_d,
                        ctx.schedule_start,
                        ctx.principal_moves,
                        ctx.bal_mods_as_of_snapshot,
                        ctx.amort_refund_moves,
                        ctx.effective_base_rate_m,
                        ctx.rate_overrides_m,
                        ctx.input.convention,
                        ctx.input.rounding_mode,
                        ctx.effective_anchor_opt,
                        ctx.anchor_schedule,
                        ctx.ppy_u32,
                    )?;
                    let unearned_after: i64 = bills
                        .iter()
                        .zip(ctx.bill_dates.iter())
                        .filter(|(_, &(_, bd))| bd > due_d)
                        .map(|(bb, _)| bb.paid_interest_cents)
                        .sum::<i64>()
                        .saturating_add(amort.amort_io_overpaid_credit_final)
                        .saturating_add(pp_due_prepaid);
                    let offset = def_at.min(unearned_after);
                    let def_rem = def_at - offset;
                    let excess_prepaid = unearned_after - offset;
                    let raw_int_signed =
                        proj_int + period_int + proj_opening_int + proj_end + def_rem + pp_due_extra - proj_int_credit;
                    let raw_int_all = raw_int_signed.max(0);
                    let excess_cr = (-raw_int_signed).max(0);
                    let all_fees = proj_dated_fees
                        + proj_open_bill_fees
                        + proj_closed_bill_fees
                        + sched_rem_f;
                    let gross_needed = proj_prin + proj_set_aside + all_fees + raw_int_all;
                    let total_needed_pre = (gross_needed - excess_prepaid).max(0);
                    let applied_cr = excess_cr.min((total_needed_pre - all_fees).max(0));
                    let total_needed_after_spill =
                        ((total_needed_pre - applied_cr).max(0) - proj_spill_cash).max(0);
                    let reb_at_due = if total_needed_after_spill > 0
                        && ctx.input.origination_fee_rebate_method != OriginationFeeRebateMethod::None
                        && ctx.input.origination_fee_cents > 0
                    {
                        calc_origination_fee_rebate(
                            ctx.input,
                            ctx.start,
                            ctx.bill_dates.iter().map(|&(_, d)| d),
                            due_d,
                        )?
                        .min(total_needed_after_spill)
                    } else {
                        0
                    };
                    let total_needed = (total_needed_after_spill - reb_at_due).max(0);
                    let eff_rem_prin = (proj_prin - excess_prepaid).max(0);
                    // Pay each future open bill's exact listed `remaining_due_cents` (`pmt_c`): nothing on a bill already paid (#81, #108, #119).
                    let eff_pmt_c = pmt_c;
                    proj_count += 1;
                    proj_date = Some(due_d.to_iso());
                    let np_need = checked_add_i64(eff_rem_prin, proj_set_aside, "projFutNpNeed")?;
                    if i == last_sched_idx || eff_pmt_c >= total_needed {
                        proj_final = Some(total_needed);
                        proj_final_period_int = (raw_int_all - excess_prepaid).max(0);
                        proj_final_fees = all_fees;
                        break;
                    } else if eff_rem_prin > 0 && eff_pmt_c >= np_need && sched_rem_p >= np_need {
                        let mut rem = eff_pmt_c + proj_spill_cash;
                        proj_spill_cash = 0;
                        let mut fees_left = all_fees;
                        let mut int_left = (raw_int_all - excess_prepaid).max(0);
                        // `AT_END` interest comes after principal and set-aside and bears no interest (#128).
                        let mut end_left = ctx.at_end_carried_after.get(bill_idx).copied().unwrap_or(0).min(int_left);
                        int_left -= end_left;
                        for owed in [
                            &mut fees_left,
                            &mut int_left,
                            &mut proj_prin,
                            &mut proj_set_aside,
                            &mut end_left,
                        ] {
                            let part = rem.min(*owed);
                            *owed -= part;
                            rem -= part;
                        }
                        proj_fees = fees_left;
                        proj_dated_fees = 0;
                        proj_open_bill_fees = 0;
                        proj_closed_bill_fees = 0;
                        proj_int = int_left;
                        proj_opening_int = 0;
                        proj_end = end_left;
                        proj_int_credit = 0;
                        proj_amort_near_payoff = true;
                        proj_final = Some(eff_pmt_c);
                        proj_cursor = due_d;
                    } else {
                        let rem_left = amort_apply_regular(
                            eff_pmt_c + proj_spill_cash,
                            sched_rem_f,
                            eff_sched_rem_i,
                            sched_rem_p,
                            &mut proj_dated_fees,
                            &mut proj_open_bill_fees,
                            &mut proj_closed_bill_fees,
                            &mut proj_opening_int,
                            &mut proj_int_credit,
                            &mut proj_int,
                            &mut proj_end,
                            &mut proj_prin,
                            &mut proj_set_aside,
                            true,
                        );
                        proj_spill_cash = if ctx.input.convert_excess_to_principal {
                            0
                        } else {
                            rem_left
                        };
                        proj_final = Some(eff_pmt_c);
                        proj_cursor = due_d;
                    }
                    continue;
                }
                proj_int = checked_add_i64(proj_int, period_int, "projInt")?;
                let total_prin_need = checked_add_i64(proj_prin, proj_set_aside, "projNeed")?;
                let fees_needed = (proj_fees - fees_not_due).max(0);
                let net_int_with_end = checked_add_i64(proj_int, proj_end, "projNeed")?;
                let excess_cr = (-net_int_with_end).max(0).min(total_prin_need);
                let total_needed_pre_reb = checked_add_i64(
                    checked_add_i64(total_prin_need - excess_cr, net_int_with_end.max(0), "projNeed")?,
                    fees_needed,
                    "projNeed",
                )?;
                let reb_at_due = if total_needed_pre_reb > 0
                    && ctx.input.origination_fee_rebate_method != OriginationFeeRebateMethod::None
                    && ctx.input.origination_fee_cents > 0
                {
                    calc_origination_fee_rebate(
                        ctx.input,
                        ctx.start,
                        ctx.bill_dates.iter().map(|&(_, d)| d),
                        due_d,
                    )?
                    .min(total_needed_pre_reb)
                } else {
                    0
                };
                let total_needed = (total_needed_pre_reb - reb_at_due).max(0);
                // Pay each future open bill's exact listed `remaining_due_cents` (`pmt_c`): nothing on a bill already paid (#81, #108, #119).
                let eff_pmt_c = pmt_c;
                if eff_pmt_c > 0 || (i == last_sched_idx && total_needed > 0) {
                    proj_count += 1;
                }
                proj_date = Some(due_d.to_iso());
                if i == last_sched_idx || eff_pmt_c >= total_needed {
                    proj_final = Some(total_needed);
                    proj_final_period_int = proj_int.max(0) + proj_end;
                    proj_final_fees = fees_needed;
                    break;
                } else {
                    if mob_due_date_proj && skip.is_none() && !ctx.is_io_bill.get(bill_idx).copied().unwrap_or(false) && bill_idx + 1 < bills.len() {
                        // Same rule as the ledger: what the open bills ask for, less all unpaid interest (the bills before are paid as listed).
                        let asked = pmt_c - sched_rem_f + proj_left_open;
                        proj_open_billed = proj_open_billed.max(asked - proj_int.max(0)).min(proj_prin);
                    }
                    let (p_before, fees_before) = (proj_prin, proj_fees);
                    pay(eff_pmt_c, &mut proj_fees, &mut proj_int, &mut proj_prin, &mut proj_set_aside, &mut proj_end);
                    if ctx.input.interest_rounding_rule == DsiInterestRoundingRule::KeepFraction
                        && eff_pmt_c > 0
                        && proj_int <= 0
                    {
                        proj_dsi_carry = None;
                    }
                    if mob_due_date_proj {
                        let p_paid = p_before - proj_prin;
                        proj_open_billed = (proj_open_billed - p_paid).max(0).min(proj_prin);
                        let outside = proj_fees_outside.min(fees_before.saturating_sub(proj_fees));
                        let own_paid = fees_before.saturating_sub(proj_fees).saturating_sub(outside);
                        proj_left_open = proj_left_open.saturating_add(own_paid).saturating_sub(sched_rem_f).max(0);
                        // The bill is covered though its own fee is still open: from here on that fee is outside the bills too (#374).
                        proj_fees_outside = proj_fees_outside
                            .saturating_add(sched_rem_f.saturating_sub(own_paid).clamp(0, eff_pmt_c.min(sched_rem_f)))
                            .saturating_sub(outside);
                    }
                    proj_final = Some(eff_pmt_c);
                    if ctx.input.billing_model != BillingModel::MonthlyOnBalance
                        || bill_idx >= mob.mob_closing_next_bill_idx
                    {
                        proj_cursor = proj_cursor.max(due_d);
                    }
                }
            }
            // In `MOB`, a trailing prepaid bill (`pmt_c == 0`) must never become `proj_date` if there is
            // no unpaid balance left; the loop guard handles that automatically.
            (proj_date, proj_final, proj_count)
        };
        Ok((
            proj_date_res,
            proj_final_res,
            proj_count_res,
            proj_final_period_int,
            proj_final_fees,
        ))
    };
    let (
        projected_payoff_date,
        projected_final_payment_cents,
        projected_remaining_payments,
    ) = if ctx.skip_projection {
        (None, None, 0u32)
    } else {
        let (
            mut projected_payoff_date,
            mut projected_final_payment_cents,
            mut projected_remaining_payments,
            _,
            _,
        ) = project(false, state.bills, cls)?;
        let (list_payoff_date, list_final_cents, list_proj_count, list_final_int, list_final_fees) =
            project(true, state.bills, cls)?;

        // The fee and the paid fee of every bill (the loop below holds `bills` mutably).
        let bill_fees: Vec<(i64, i64)> =
            state.bills.iter().map(|b| (b.scheduled_fees_cents, b.paid_fees_cents)).collect();

        // Issue #67 & #108: Adjust open bills so paying every open bill as listed closes the loan at exact $0.00
        // (nothing left owed and nothing overpaid) across all models and payment histories.
        if !cls.is_paid_in_full && cls.payoff_quote_cents > 0 && ctx.cancel_date_as_of.is_none() {
            let proj_po_ymd = list_payoff_date.as_deref().and_then(Ymd::parse);
            let fees_before_prin_trim = !ctx.input.fees_count_toward_delinquency && {
                let wf: Vec<&str> = if ctx.input.allocation_strategy == AllocationStrategy::CustomOrder
                    && !ctx.input.custom_waterfall.is_empty()
                {
                    ctx.input.custom_waterfall.iter().map(String::as_str).collect()
                } else {
                    vec!["FEES", "INTEREST", "PRINCIPAL"]
                };
                let f_pos = wf.iter().position(|&b| b == "FEES");
                let p_pos = wf.iter().position(|&b| b == "PRINCIPAL");
                let i_pos = wf.iter().position(|&b| b == "INTEREST");
                matches!((f_pos, p_pos, i_pos), (Some(fi), Some(pi), Some(ii)) if fi < pi || fi < ii)
            };
            // Fees paid out of the other bills' payments leave that much more principal for the last bill `last`.
            // Fees paid on or before the last MODIFY are already reflected in the new plan's balance (#313 Point 4).
            let principal_moved_by_fees = |last: Ymd, last_fees: i64| -> i64 {
                let plan_date = ctx
                    .modifications_records
                    .iter()
                    .filter_map(|m| Ymd::parse(&m.effective_date))
                    .max();
                let fees_in_plan: i64 = plan_date.map_or(0, |plan| {
                    state
                        .deposit_traces
                        .iter()
                        .filter(|t| {
                            t.active
                                && t.applied_as_of_snapshot
                                && Ymd::parse(&t.effective_date).is_some_and(|d| d <= plan)
                        })
                        .map(|t| t.allocated_fees_cents)
                        .fold(0i64, i64::saturating_add)
                });
                let mut fees = cls.total_paid_fees.saturating_sub(fees_in_plan) + cls.unpaid_fees_now - last_fees;
                for (&(fee, paid), &(_, d)) in bill_fees.iter().zip(ctx.bill_dates.iter()) {
                    if d > ctx.snapshot && d <= last {
                        fees += (fee - paid).max(0);
                    }
                    if d < last && ctx.input.fees_count_toward_delinquency {
                        fees -= fee;
                    }
                }
                fees.max(0)
            };
            // 1. If there is no past due and an open unpaid bill on `due == snapshot` exceeds today's payoff
            //    (or is the final nonzero bill and differs from payoff), align it and clear trailing unpaid bills.
            let last_nonzero_due = state.bills
                .iter()
                .zip(ctx.bill_dates.iter())
                .rev()
                .find(|(b, _)| b.total_due_cents > 0)
                .map(|(_, &(_, d))| d);
            let mut capped_on_snapshot = false;
            let mut capped_last_d: Option<Ymd> = None;
            let mut fee_trim_cap: Option<(Ymd, i64)> = None;
            let has_unpaid_prior_bill = state.bills
                .iter()
                .zip(ctx.bill_dates.iter())
                .any(|(b, &(_, d))| d < ctx.snapshot && b.remaining_due_cents > 0);
            if cls.total_past_due_cents == 0 && !has_unpaid_prior_bill {
                for (b, &(_, d)) in state.bills.iter_mut().zip(ctx.bill_dates.iter()) {
                    let is_last_nz = last_nonzero_due == Some(d);
                    if d == ctx.snapshot
                        && b.total_paid_cents == 0
                        && (b.remaining_due_cents > cls.payoff_quote_cents
                            || (is_last_nz && b.remaining_due_cents != cls.payoff_quote_cents))
                    {
                        let old_si = b.scheduled_interest_cents;
                        let old_sp = b.scheduled_principal_cents;
                        let cap = cls.payoff_quote_cents;
                        let fees = cls.unpaid_fees_now.min(cap);
                        let moved = principal_moved_by_fees(d, fees);
                        let kept_sp = b.scheduled_principal_cents + moved;
                        let int = cls.accrued_interest_to_snapshot_cents.min(cap - fees);
                        let extra_is_int = cap - fees - kept_sp;
                        let new_si = if cap > b.total_due_cents && extra_is_int >= old_si.min(int) {
                            extra_is_int
                        } else {
                            int
                        };
                        let new_sp = (cap - fees - new_si).max(0);
                        b.scheduled_interest_cents = new_si;
                        b.scheduled_principal_cents = new_sp;
                        b.total_due_cents = cap;
                        b.remaining_due_cents = cap;
                        b.closing_balance_cents = 0;
                        if !ctx.input.fees_count_toward_delinquency {
                            let sp_added = (new_sp - old_sp).max(0);
                            let trim = moved.min(sp_added);
                            if trim > 0 {
                                fee_trim_cap = Some((d, trim));
                            }
                        }
                        cls.total_scheduled_interest_cents =
                            (cls.total_scheduled_interest_cents - old_si + new_si).max(0);
                        capped_on_snapshot = true;
                        capped_last_d = Some(d);
                    } else if capped_on_snapshot
                        && d > ctx.snapshot
                        && b.total_paid_cents == 0
                        && b.total_due_cents > 0
                    {
                        cls.total_scheduled_interest_cents =
                            (cls.total_scheduled_interest_cents - b.scheduled_interest_cents).max(0);
                        b.opening_balance_cents = 0;
                        b.scheduled_interest_cents = 0;
                        b.scheduled_principal_cents = 0;
                        b.total_due_cents = 0;
                        b.remaining_due_cents = 0;
                        b.closing_balance_cents = 0;
                        b.status = "PAID".into();
                    }
                }
            }
            let mut trimmed_by_parts_cap = 0i64;
            if let Some(cap_d) = capped_last_d {
                if fees_before_prin_trim {
                    for (eb, &(_, eb_d)) in state.bills.iter_mut().zip(ctx.bill_dates.iter()) {
                        if eb_d < cap_d && eb.total_due_cents > 0 && eb.scheduled_fees_cents > 0 {
                            let excess = (eb
                                .scheduled_fees_cents
                                .saturating_add(eb.scheduled_interest_cents)
                                .saturating_add(eb.scheduled_principal_cents)
                                - eb.total_due_cents)
                                .max(0);
                            let cut = excess.min(eb.scheduled_fees_cents).min(eb.scheduled_principal_cents);
                            if cut > 0 {
                                eb.scheduled_principal_cents -= cut;
                                trimmed_by_parts_cap = trimmed_by_parts_cap.saturating_add(cut);
                            }
                        }
                    }
                }
            }
            if let Some((last_d, trim_total)) = fee_trim_cap {
                let mut to_trim = (trim_total - trimmed_by_parts_cap).max(0);
                if to_trim > 0 {
                    for (eb, &(_, eb_d)) in state.bills.iter_mut().zip(ctx.bill_dates.iter()) {
                        if to_trim <= 0 {
                            break;
                        }
                        if eb_d < last_d && eb.late_fee_credit_cents > 0 {
                            let avail = (eb.scheduled_principal_cents - eb.paid_principal_cents).max(0);
                            let cut = eb.late_fee_credit_cents.min(avail).min(to_trim);
                            eb.scheduled_principal_cents -= cut;
                            to_trim -= cut;
                        }
                    }
                }
            }
            // 1b. If open due bills (`d <= snapshot`) already cover the entire payoff, zero trailing unpaid future bills
            //     and trim any excess past-due amount above `payoff_quote_cents`.
            // A dated fee is owed outside the bills (a bill due today takes it), so overdue bills hold at most
            // the payoff without it.
            let bill_due_today = state.bills
                .iter()
                .zip(ctx.bill_dates.iter())
                .any(|(b, &(_, d))| d == ctx.snapshot && b.remaining_due_cents > 0);
            let fees_off_bills: i64 = if bill_due_today {
                0
            } else {
                cls.fee_ledger
                    .iter()
                    .map(|f| f.remaining_unpaid_cents.max(0))
                    .fold(0i64, i64::saturating_add)
            };
            let due_bills_hold_at_most = (cls.payoff_quote_cents - fees_off_bills).max(0);
            let due_bills_hold: i64 = state.bills
                .iter()
                .zip(ctx.bill_dates.iter())
                .filter(|(_, &(_, d))| d <= ctx.snapshot)
                .map(|(b, _)| b.remaining_due_cents)
                .fold(0i64, i64::saturating_add);
            let due_bills_hold_all = (list_proj_count == 0 && list_payoff_date.is_none())
                || (fees_off_bills > 0 && due_bills_hold > due_bills_hold_at_most);
            if !capped_on_snapshot && due_bills_hold_all {
                for (b, &(_, d)) in state.bills.iter_mut().zip(ctx.bill_dates.iter()) {
                    if d > ctx.snapshot && b.total_paid_cents == 0 && b.total_due_cents > 0 {
                        cls.total_scheduled_interest_cents =
                            (cls.total_scheduled_interest_cents - b.scheduled_interest_cents).max(0);
                        b.opening_balance_cents = 0;
                        b.scheduled_interest_cents = 0;
                        b.scheduled_principal_cents = 0;
                        b.total_due_cents = 0;
                        b.remaining_due_cents = 0;
                        b.closing_balance_cents = 0;
                        b.status = "PAID".into();
                    }
                }
                let due_rem_sum: i64 = state.bills
                    .iter()
                    .zip(ctx.bill_dates.iter())
                    .filter(|(_, &(_, d))| d <= ctx.snapshot)
                    .map(|(b, _)| b.remaining_due_cents)
                    .fold(0i64, i64::saturating_add);
                let mut excess = (due_rem_sum - due_bills_hold_at_most).max(0);
                let to_trim = excess;
                let open_prin: i64 = state.bills
                    .iter()
                    .zip(ctx.bill_dates.iter())
                    .filter(|(b, &(_, d))| d <= ctx.snapshot && b.remaining_due_cents > 0)
                    .map(|(b, _)| open_principal(b))
                    .fold(0i64, i64::saturating_add);
                if excess > 0 {
                    // #298.6: Two-pass trim keeps scheduledInterest + scheduledPrincipal == totalDue
                    // without turning principal into fake interest when trimming across multiple bills.
                    let prin_excess = (open_prin - cls.remaining_principal - *state.set_aside_cents).max(0);
                    let mut p_to_cut = excess.min(prin_excess);
                    if p_to_cut > 0 {
                        for (b, &(_, d)) in state.bills.iter_mut().zip(ctx.bill_dates.iter()).rev() {
                            if p_to_cut <= 0 {
                                break;
                            }
                            if d <= ctx.snapshot && b.remaining_due_cents > 0 {
                                let p_rem = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                                let cut = p_to_cut.min(p_rem).min(b.remaining_due_cents);
                                if cut > 0 {
                                    b.scheduled_principal_cents -= cut;
                                    b.cut_cents += cut;
                                    b.remaining_due_cents -= cut;
                                    b.total_due_cents = (b.total_due_cents - cut).max(b.total_paid_cents);
                                    if b.remaining_due_cents == 0 {
                                        b.days_past_due = 0;
                                        b.status = "PAID".into();
                                    }
                                    p_to_cut -= cut;
                                    excess -= cut;
                                }
                            }
                        }
                    }
                    if excess > 0 {
                        for (b, &(_, d)) in state.bills.iter_mut().zip(ctx.bill_dates.iter()).rev() {
                            if excess <= 0 {
                                break;
                            }
                            if d <= ctx.snapshot && b.remaining_due_cents > 0 {
                                let cut = excess.min(b.remaining_due_cents);
                                let i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                                let cut_i = cut.min(i_rem);
                                let p_rem = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                                let cut_p = (cut - cut_i).min(p_rem);
                                b.scheduled_interest_cents -= cut_i;
                                b.scheduled_principal_cents -= cut_p;
                                b.cut_cents += cut;
                                cls.total_scheduled_interest_cents =
                                    (cls.total_scheduled_interest_cents - cut_i).max(0);
                                b.remaining_due_cents -= cut;
                                b.total_due_cents = (b.total_due_cents - cut).max(b.total_paid_cents);
                                if b.remaining_due_cents == 0 {
                                    b.days_past_due = 0;
                                    b.status = "PAID".into();
                                }
                                excess -= cut;
                            }
                        }
                    }
                    // Once the loan is past its last due date and past due, tolerated shortfalls are past due too.
                    let past_maturity_now = ctx.bill_dates.last().is_some_and(|&(_, tld)| tld < ctx.snapshot);
                    // Trimming a due bill down into the delinquency tolerance clears its PAST_DUE status (#313 Point 8, #302).
                    let mut cleared_any_dpd = false;
                    for bi in 0..state.bills.len() {
                        if ctx.bill_dates[bi].1 <= ctx.snapshot
                            && state.bills[bi].days_past_due > 0
                            && state.bills[bi].remaining_due_cents > 0
                        {
                            let bill_base = if ctx.input.delinquency_threshold_pct_bps.is_some() {
                                super::helpers::bill_pct_rule_base(&state.bills[bi], ctx.input.opening.as_ref())
                            } else {
                                state.bills[bi].total_due_cents
                            };
                            let delinq_limit = super::helpers::bill_delinquency_limit_cents(
                                ctx.input.delinquency_threshold_cents,
                                ctx.input.delinquency_threshold_pct_bps,
                                bill_base,
                            );
                            let status_rem = if ctx.input.delinquency_threshold_pct_bps.is_some() {
                                super::helpers::status_remaining_of(
                                    state.bills,
                                    bi,
                                    ctx.input.delinquency_threshold_pct_bps,
                                    ctx.input.opening.as_ref(),
                                    0,
                                    None,
                                )
                            } else {
                                state.bills[bi].remaining_due_cents
                            };
                            if status_rem <= delinq_limit {
                                state.bills[bi].days_past_due = 0;
                                state.bills[bi].status = if state.bills[bi].total_paid_cents > 0 {
                                    "PARTIAL".into()
                                } else {
                                    "OPEN".into()
                                };
                                cleared_any_dpd = true;
                            }
                        }
                    }
                    if cleared_any_dpd {
                        cls.max_days_past_due = state
                            .bills
                            .iter()
                            .map(|b| b.days_past_due)
                            .max()
                            .unwrap_or(0);
                    }
                    let all_past_due = past_maturity_now
                        && state.bills.iter().any(|b| b.days_past_due > 0);
                    let past_due_rem_sum: i64 = state
                        .bills
                        .iter()
                        .zip(ctx.bill_dates.iter())
                        .enumerate()
                        .filter(|(bi, (b, &(_, due_ymd)))| {
                            if b.days_past_due > 0 {
                                true
                            } else if all_past_due {
                                let eff_due = ctx
                                    .bill_reopen_due_floor
                                    .get(*bi)
                                    .and_then(|o| *o)
                                    .map_or(due_ymd, |fl| due_ymd.max(fl));
                                eff_due < ctx.snapshot && b.remaining_due_cents > 0
                            } else {
                                false
                            }
                        })
                        .map(|(_, (b, _))| b.remaining_due_cents)
                        .fold(0i64, i64::saturating_add);
                    cls.total_past_due_cents = cls.total_past_due_cents.min(past_due_rem_sum);
                }
                // What the overdue bills do not hold (such as a dated fee) goes on the next bill.
                let due_rem_sum = due_rem_sum - (to_trim - excess);
                if due_rem_sum < cls.payoff_quote_cents {
                    let shortfall = cls.payoff_quote_cents - due_rem_sum;
                    if let Some((b, _)) = state.bills
                        .iter_mut()
                        .zip(ctx.bill_dates.iter())
                        .rev()
                        .find(|(b, &(_, d))| d == ctx.snapshot && b.remaining_due_cents > 0)
                    {
                        b.total_due_cents =
                            checked_add_i64(b.total_due_cents, shortfall, "maturityShortfallTotal")?;
                        b.remaining_due_cents =
                            checked_add_i64(b.remaining_due_cents, shortfall, "maturityShortfallRem")?;
                    } else {
                        // #145 Small #18/#19 & #243: Place exact residual shortfall on `d == snapshot`
                        // if present, else wake the first zeroed future bill with exact accrued
                        // interest to its due date so paying listed open bills closes at $0.00.
                        if let Some((b, _)) = state.bills
                            .iter_mut()
                            .zip(ctx.bill_dates.iter())
                            .find(|(b, &(_, d))| d == ctx.snapshot && (b.total_due_cents == 0 || b.remaining_due_cents > 0))
                        {
                            let (residual_i, residual_p) = if ctx.reopened_on_any.is_some() {
                                let ri = cls.accrued_interest_to_snapshot_cents.min(shortfall);
                                (ri, (shortfall - ri).max(0))
                            } else {
                                // On non-reopened early-ending schedules, earlier bills already
                                // scheduled all principal (#15 Case 1 / #243).
                                (shortfall, 0)
                            };
                            b.scheduled_interest_cents =
                                checked_add_i64(b.scheduled_interest_cents, residual_i, "reopenSnapInt")?;
                            b.scheduled_principal_cents =
                                checked_add_i64(b.scheduled_principal_cents, residual_p, "reopenSnapPrin")?;
                            b.total_due_cents =
                                checked_add_i64(b.total_due_cents, shortfall, "reopenSnapTotal")?;
                            b.remaining_due_cents =
                                checked_add_i64(b.remaining_due_cents, shortfall, "reopenSnapRem")?;
                            b.status = "OPEN".into();
                            cls.total_scheduled_interest_cents =
                                checked_add_i64(cls.total_scheduled_interest_cents, residual_i, "totalScheduledInterestCents")?;
                        } else if let Some(fi) = state.bills
                            .iter()
                            .zip(ctx.bill_dates.iter())
                            .enumerate()
                            .position(|(idx, (b, &(_, d)))| {
                                d > ctx.snapshot
                                    && b.total_paid_cents == 0
                                    && b.total_due_cents == 0
                                    && !(idx + 1 < state.bills.len() && ctx.skipped_set.contains(&b.bill_no))
                            })
                            .or_else(|| {
                                state.bills
                                    .iter()
                                    .zip(ctx.bill_dates.iter())
                                    .position(|(b, &(_, d))| d > ctx.snapshot && b.total_paid_cents == 0 && b.total_due_cents == 0)
                            })
                            .or_else(|| {
                                // `AMORTIZED`: bills paid ahead keep their interest, so the rest falls due with the last one.
                                let with_last = ctx.input.billing_model == BillingModel::Amortized
                                    && amort.amort_post_near_payoff_final.is_none();
                                let mut paid_ahead = state.bills
                                    .iter()
                                    .zip(ctx.bill_dates.iter())
                                    .enumerate()
                                    .filter(|(_, (b, &(_, d)))| d > ctx.snapshot && b.remaining_due_cents == 0)
                                    .map(|(i, _)| i);
                                if with_last { paid_ahead.next_back() } else { paid_ahead.next() }
                            })
                        {
                            let due_y = ctx.bill_dates[fi].1;
                            let is_mob = ctx.input.billing_model == BillingModel::MonthlyOnBalance;
                            let is_mob_whole = is_mob
                                && !ctx.input.partial_months.period_length_is_by_days();
                            // Interest a skipped month put at the end of the loan is paid after the principal.
                            let mob_billed_int = (cls.accrued_interest_to_snapshot_cents
                                - mob.mob_closing_stub_interest
                                - ctx.closing_at_end_int)
                                .max(0);
                            let wake_order: Vec<&str> = if ctx.input.allocation_strategy == AllocationStrategy::CustomOrder
                                && !ctx.default_waterfall.is_empty()
                            {
                                ctx.default_waterfall.iter().map(|s| s.as_str()).collect()
                            } else {
                                vec!["FEES", "INTEREST", "PRINCIPAL"]
                            };
                            let clears_prin = if is_mob && mob.mob_closing_stub_interest > 0 {
                                cash_to_clear_principal(
                                    &wake_order,
                                    cls.unpaid_fees_now,
                                    mob_billed_int,
                                    cls.remaining_principal,
                                )
                                .is_some_and(|need| due_rem_sum >= need)
                            } else {
                                true
                            };
                            let eff_shortfall = if is_mob && !clears_prin {
                                (shortfall - mob.mob_closing_stub_interest).max(0)
                            } else {
                                shortfall
                            };
                            let mut f_left = cls.unpaid_fees_now;
                            let mut i_left = if is_mob && !clears_prin {
                                mob_billed_int
                            } else {
                                (cls.accrued_interest_to_snapshot_cents - ctx.closing_at_end_int).max(0)
                            };
                            let mut p_left = cls.remaining_principal;
                            let mut sa_left = *state.set_aside_cents;
                            let mut end_left = ctx.closing_at_end_int;
                            let mut rem_cash = due_rem_sum;
                            for bucket in &wake_order {
                                match *bucket {
                                    "FEES" => {
                                        let part = rem_cash.min(f_left.max(0));
                                        f_left -= part;
                                        rem_cash -= part;
                                    }
                                    "INTEREST" => {
                                        let part = rem_cash.min(i_left.max(0));
                                        i_left -= part;
                                        rem_cash -= part;
                                    }
                                    _ => {
                                        let p_part = rem_cash.min(p_left.max(0));
                                        p_left -= p_part;
                                        rem_cash -= p_part;
                                        let sa_part = rem_cash.min(sa_left.max(0));
                                        sa_left -= sa_part;
                                        rem_cash -= sa_part;
                                    }
                                }
                            }
                            end_left -= rem_cash.min(end_left.max(0));
                            let _ = (f_left, i_left, sa_left, end_left);
                            let rem_p = p_left.min(eff_shortfall);
                            // An interest credit larger than the interest so far lowers the payoff, not the principal that
                            // bears interest (`AMORTIZED`: once most of the loan is paid early).
                            let by_the_day = ctx.input.billing_model != BillingModel::Amortized
                                || amort.amort_post_near_payoff_final.is_some();
                            let prin_for_extra = if by_the_day { p_left } else { rem_p };
                            let mob_la = mob.mob_closing_last_assessed.unwrap_or(ctx.snapshot);
                            let mob_cleared_on_snap = is_mob
                                && due_rem_sum > 0
                                && cash_to_clear_principal(
                                    &wake_order,
                                    cls.unpaid_fees_now,
                                    mob_billed_int,
                                    cls.remaining_principal,
                                )
                                .is_some_and(|need| due_rem_sum >= need);
                            let use_mob_projected = is_mob
                                && due_y > mob_la
                                && (!clears_prin
                                    || (ctx.reopened_on_any.is_none() && !mob_cleared_on_snap));
                            let extra_i = if is_mob && due_y <= mob_la {
                                // Already assessed (e.g., paid inside earlyPaymentWindowDays, #243 comment 1).
                                0
                            } else if ctx.input.billing_model == BillingModel::Amortized
                                && ctx.reopened_on_any.is_none()
                                && amort.amort_post_near_payoff_final.is_none()
                                && due_rem_sum < cls.remaining_principal.saturating_add(*state.set_aside_cents)
                            {
                                // #298.8: On non-reopened, non-post-near-payoff AMORTIZED, paying a woken trailing bill
                                // on its due date incurs $0 stub interest in `compute_amortized_payoff_as_of`.
                                // Interest already paid for the days up to then is earned by then, so it no longer lowers the payoff.
                                cls.unearned_interest_paid_cents.max(0)
                            } else if use_mob_projected {
                                let la = mob_la;
                                let paid_p = (cls.remaining_principal - prin_for_extra).max(0);
                                let wake_mods: Vec<(Ymd, i64)> = if ctx.snapshot > la && ctx.snapshot < due_y {
                                    let mut v: Vec<(Ymd, i64)> = ctx.principal_moves
                                        .iter()
                                        .copied()
                                        .filter(|&(d, a)| a != 0 && d > la && d <= ctx.snapshot)
                                        .collect();
                                    if paid_p > 0 {
                                        if ctx.input.partial_months.extra_principal_is_by_days() {
                                            v.push((ctx.snapshot, -paid_p));
                                        } else {
                                            let mut pos_split = 0i64;
                                            for &(md, a) in &v {
                                                if md == ctx.snapshot {
                                                    pos_split = (pos_split + a).max(0);
                                                }
                                            }
                                            let offset = paid_p.min(pos_split);
                                            if offset > 0 {
                                                v.push((ctx.snapshot, -offset));
                                            }
                                        }
                                    }
                                    net_dated_deltas(v, "reopenWakeNetModCents")?
                                } else {
                                    Vec::new()
                                };
                                if (prin_for_extra > 0 || !wake_mods.is_empty()) && due_y > la {
                                    let b_ps = Ymd::parse(&state.bills[fi].period_start).unwrap_or(la);
                                    let pf = ctx.period_freqs
                                        .get(fi)
                                        .copied()
                                        .unwrap_or(ctx.active_freq);
                                    let anc = ctx.period_anchor_days
                                        .get(fi)
                                        .copied()
                                        .unwrap_or(ctx.effective_first_anchor);
                                    let pair = ctx.period_sm_pairs
                                        .get(fi)
                                        .copied()
                                        .unwrap_or(ctx.active_sm_pair);
                                    let anc_opt = if ctx.input.convention == DayCountConvention::Thirty360Us {
                                        ctx.effective_anchor_opt
                                    } else if ctx.use_anchor_for_conv {
                                        Some(anc)
                                    } else {
                                        None
                                    };
                                    let forced = ctx.mob_forced_by_days.contains(&state.bills[fi].bill_no);
                                    let waived_in_period = ctx.waived_skip_intervals
                                        .iter()
                                        .any(|&(a, b)| a < due_y && b > la);
                                    compute_mob_projected_period_interest(MobProjectedPeriodParams {
                                        from_d: la,
                                        due_d: due_y,
                                        bill_period_start: b_ps,
                                        end_prin: prin_for_extra,
                                        mods: wake_mods,
                                        open_split: None,
                                        pf,
                                        anc,
                                        sm_pair: pair,
                                        anc_opt,
                                        anchor_schedule: ctx.anchor_schedule,
                                        forced_by_days: forced,
                                        waived_in_period,
                                        mob_period_by_days: ctx.input.partial_months.period_length_is_by_days(),
                                        extra_prin_by_days: ctx.input.partial_months.extra_principal_is_by_days(),
                                        rate_timeline: ctx.rate_timeline,
                                        rate_overrides_m: ctx.rate_overrides_m,
                                        effective_base_rate_m: ctx.effective_base_rate_m,
                                        convention: ctx.input.convention,
                                        rounding_mode: ctx.input.rounding_mode,
                                    })?
                                } else {
                                    0
                                }
                            } else if ctx.input.billing_model == BillingModel::DailySimpleInterest
                                && prin_for_extra > 0
                                && due_y > ctx.snapshot
                            {
                                let anc = ctx.period_anchor_days.get(fi).copied().unwrap_or(ctx.effective_first_anchor);
                                let anc_opt = if ctx.input.convention == DayCountConvention::Thirty360Us {
                                    ctx.effective_anchor_opt
                                } else if ctx.use_anchor_for_conv {
                                    Some(anc)
                                } else {
                                    None
                                };
                                let pf = ctx.period_freqs
                                    .get(fi)
                                    .copied()
                                    .unwrap_or(ctx.active_freq);
                                // #243 & #243 comment 2: Continue from the closing rounding state so
                                // paying the woken bill on its due date closes the loan at exact $0.00.
                                match ctx.input.interest_rounding_rule {
                                    DsiInterestRoundingRule::WithinBillingPeriod => {
                                        let mut wbp = dsi
                                            .dsi_wbp_closing_state
                                            .clone()
                                            .unwrap_or_else(WithinBillingPeriodAccrual::new);
                                        let due_dates: Vec<Ymd> = ctx.bill_dates.iter().map(|&(_, d)| d).collect();
                                        accrue_within_billing_period(
                                            prin_for_extra,
                                            ctx.snapshot,
                                            due_y,
                                            ctx.effective_base_rate_m,
                                            ctx.rate_overrides_m,
                                            ctx.input.convention,
                                            ctx.input.rounding_mode,
                                            anc,
                                            ctx.anchor_schedule,
                                            pf.periods_per_year_u32(),
                                            &due_dates,
                                            &mut wbp,
                                            None,
                                            None,
                                        )?
                                        .0
                                    }
                                    DsiInterestRoundingRule::KeepFraction => {
                                        // Clearing unpaid interest while waking a future bill drops stale carry just like engine_dsi (#313 Point 14).
                                        let wake_carry = if due_rem_sum > 0 && i_left <= 0 {
                                            None
                                        } else {
                                            dsi.dsi_closing_carry
                                        };
                                        accrue_across_rates_and_anchors_with_carry(
                                            prin_for_extra,
                                            ctx.snapshot,
                                            due_y,
                                            ctx.effective_base_rate_m,
                                            ctx.rate_overrides_m,
                                            ctx.input.convention,
                                            ctx.input.rounding_mode,
                                            anc_opt,
                                            ctx.anchor_schedule,
                                            pf.periods_per_year_u32(),
                                            wake_carry,
                                            None,
                                            None,
                                        )?
                                        .0
                                    }
                                    DsiInterestRoundingRule::PerPayment => {
                                        if due_rem_sum == 0 && prin_for_extra == dsi.dsi_principal {
                                            if ctx.input.convention == DayCountConvention::Thirty360Us {
                                                if let Some((orig_d, orig_ui, orig_carry)) = dsi.dsi_closing_stretch_origin {
                                                    let total_from_orig = accrue_across_rates_and_anchors_with_carry(
                                                        prin_for_extra,
                                                        orig_d,
                                                        due_y,
                                                        ctx.effective_base_rate_m,
                                                        ctx.rate_overrides_m,
                                                        ctx.input.convention,
                                                        ctx.input.rounding_mode,
                                                        anc_opt,
                                                        ctx.anchor_schedule,
                                                        pf.periods_per_year_u32(),
                                                        orig_carry,
                                                        None,
                                                        None,
                                                    )?
                                                    .0;
                                                    let already_snap = ((cls.accrued_interest_to_snapshot_cents
                                                        - ctx.closing_at_end_int)
                                                        - orig_ui)
                                                        .max(0);
                                                    total_from_orig.saturating_sub(already_snap).max(0)
                                                } else {
                                                    accrue_across_rates_and_anchors(
                                                        prin_for_extra,
                                                        ctx.snapshot,
                                                        due_y,
                                                        ctx.effective_base_rate_m,
                                                        ctx.rate_overrides_m,
                                                        ctx.input.convention,
                                                        ctx.input.rounding_mode,
                                                        anc_opt,
                                                        ctx.anchor_schedule,
                                                        pf.periods_per_year_u32(),
                                                        None,
                                                        None,
                                                    )?
                                                    .0
                                                }
                                            } else {
                                                accrue_across_rates_and_anchors_with_carry(
                                                    prin_for_extra,
                                                    ctx.snapshot,
                                                    due_y,
                                                    ctx.effective_base_rate_m,
                                                    ctx.rate_overrides_m,
                                                    ctx.input.convention,
                                                    ctx.input.rounding_mode,
                                                    anc_opt,
                                                    ctx.anchor_schedule,
                                                    pf.periods_per_year_u32(),
                                                    dsi.dsi_closing_carry,
                                                    None,
                                                    None,
                                                )?
                                                .0
                                            }
                                        } else {
                                            accrue_across_rates_and_anchors(
                                                prin_for_extra,
                                                ctx.snapshot,
                                                due_y,
                                                ctx.effective_base_rate_m,
                                                ctx.rate_overrides_m,
                                                ctx.input.convention,
                                                ctx.input.rounding_mode,
                                                anc_opt,
                                                ctx.anchor_schedule,
                                                pf.periods_per_year_u32(),
                                                None,
                                                None,
                                            )?
                                            .0
                                        }
                                    }
                                }
                            } else if let Some((np_d, _, _)) = amort.amort_post_near_payoff_final.filter(|&(d, p, _)| {
                                due_rem_sum == 0 && p > 0 && p == prin_for_extra && d <= ctx.snapshot && due_y > ctx.snapshot
                            }) {
                                // One stretch from the near payoff to the due date, as the payoff counts it: two rounded
                                // stretches (up to today, from today on) can be a cent off.
                                let earned_by = |day: Ymd| -> Result<i64, String> {
                                    if day <= np_d {
                                        return Ok(0);
                                    }
                                    accrue_across_rates_and_anchors(
                                        prin_for_extra,
                                        np_d,
                                        day,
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
                                    .map(|(cents, _)| cents)
                                };
                                (earned_by(due_y)? - earned_by(ctx.snapshot)?).max(0)
                            } else if prin_for_extra > 0 && due_y > ctx.snapshot {
                                let period_start_y = Ymd::parse(&state.bills[fi].period_start);
                                let full_mob_period = is_mob_whole
                                    && ctx.reopened_on_any.is_none_or(|rd| period_start_y.is_some_and(|ps| rd <= ps));
                                if full_mob_period {
                                    let pf = ctx.period_freqs
                                        .get(fi)
                                        .copied()
                                        .unwrap_or(ctx.active_freq);
                                    let rate_at_s = ctx.rate_overrides_m
                                        .iter()
                                        .rev()
                                        .find(|&&(rd, _)| rd <= ctx.snapshot)
                                        .map(|&(_, r)| r)
                                        .unwrap_or(ctx.effective_base_rate_m);
                                    let num = (prin_for_extra as i128).saturating_mul(rate_at_s as i128);
                                    let den = (pf.periods_per_year_u32() as i128) * 1_000_000i128;
                                    i128_to_i64_checked(round_rational(num, den, ctx.input.rounding_mode), "reopenWakeMobInt")?
                                } else {
                                    let anc = ctx.period_anchor_days.get(fi).copied().unwrap_or(ctx.effective_first_anchor);
                                    let anc_opt = if ctx.input.convention == DayCountConvention::Thirty360Us {
                                        ctx.effective_anchor_opt
                                    } else if ctx.use_anchor_for_conv {
                                        Some(anc)
                                    } else {
                                        None
                                    };
                                    let pf = ctx.period_freqs
                                        .get(fi)
                                        .copied()
                                        .unwrap_or(ctx.active_freq);
                                    accrue_across_rates_and_anchors(
                                        prin_for_extra,
                                        ctx.snapshot,
                                        due_y,
                                        ctx.effective_base_rate_m,
                                        ctx.rate_overrides_m,
                                        ctx.input.convention,
                                        ctx.input.rounding_mode,
                                        anc_opt,
                                        ctx.anchor_schedule,
                                        pf.periods_per_year_u32(),
                                        None,
                                        None,
                                    )?
                                    .0
                                }
                            } else {
                                0
                            };
                            let wake_tot = if cls.origination_fee_rebate_cents > 0 {
                                let pre_reb = checked_add_i64(
                                    checked_add_i64(eff_shortfall, cls.origination_fee_rebate_cents, "reopenWakePreReb")?,
                                    extra_i,
                                    "reopenWakePreReb",
                                )?;
                                let reb_due = calc_origination_fee_rebate(
                                    ctx.input,
                                    ctx.start,
                                    ctx.bill_dates.iter().map(|&(_, d)| d),
                                    due_y,
                                )?
                                .min(pre_reb);
                                (pre_reb - reb_due).max(0)
                            } else {
                                checked_add_i64(eff_shortfall, extra_i, "reopenWakeTotal")?
                            };
                            // #243: On non-reopened early-ending schedules, earlier bills already
                            // scheduled all of the loan principal, so bill the leftover as interest
                            // (matching `#15 Case 1` at maturity).
                            let (wake_i, wake_p) = if ctx.reopened_on_any.is_some() {
                                (
                                    checked_add_i64((eff_shortfall - rem_p).max(0), extra_i, "reopenWakeInt")?,
                                    rem_p,
                                )
                            } else {
                                (wake_tot, 0)
                            };
                            // The bill's own fee opens later than today: a bill that was paid before that does not ask it yet, but
                            // it is owed when the rest falls due (#374).
                            let b = &mut state.bills[fi];
                            let own_fee = b
                                .scheduled_fees_cents
                                .saturating_add(b.scheduled_interest_cents)
                                .saturating_add(b.scheduled_principal_cents)
                                .saturating_sub(b.total_due_cents)
                                .clamp(0, (b.scheduled_fees_cents - b.paid_fees_cents).max(0));
                            let wake_tot = if b.total_paid_cents > 0 && ctx.bill_dates[fi].0 > ctx.snapshot {
                                checked_add_i64(wake_tot, own_fee, "reopenWakeOwnFee")?
                            } else {
                                wake_tot
                            };
                            b.scheduled_interest_cents =
                                checked_add_i64(b.scheduled_interest_cents, wake_i, "reopenWakeSchedInt")?;
                            b.scheduled_principal_cents =
                                checked_add_i64(b.scheduled_principal_cents, wake_p, "reopenWakeSchedPrin")?;
                            b.total_due_cents =
                                checked_add_i64(b.total_due_cents, wake_tot, "reopenWakeDueTotal")?;
                            b.remaining_due_cents =
                                checked_add_i64(b.remaining_due_cents, wake_tot, "reopenWakeDueRem")?;
                            if b.total_paid_cents == 0 {
                                b.opening_balance_cents = rem_p;
                            }
                            b.closing_balance_cents = 0;
                            b.status = if b.total_paid_cents > 0 {
                                "PARTIAL".into()
                            } else if ctx.bill_dates[fi].0 <= ctx.snapshot {
                                "OPEN".into()
                            } else {
                                "UPCOMING".into()
                            };
                            cls.total_scheduled_interest_cents =
                                checked_add_i64(cls.total_scheduled_interest_cents, wake_i, "totalScheduledInterestCents")?;
                        }
                    }
                }
                // Issue #145 Small #15: when principal was reduced by more than the zeroed later bills held,
                // trim only the surplus scheduled principal above `expected_prin` from due bills without touching
                // `scheduled_interest_cents` or past-maturity payments.
                let base_sched_prin = ctx.input
                    .opening
                    .as_ref()
                    .map(|o| {
                        o.scheduled_principal_cents.unwrap_or_else(|| {
                            let past_due_prin: i64 = o
                                .unpaid_bills
                                .iter()
                                .map(|ub| match (ub.remaining_principal_cents, ub.remaining_interest_cents) {
                                    (Some(rp), _) => rp,
                                    (None, Some(ri)) => (ub.remaining_cents - ri).max(0),
                                    (None, None) => ub.remaining_cents,
                                })
                                .fold(0i64, i64::saturating_add);
                            (o.principal_cents - past_due_prin).max(0)
                        })
                    })
                    .unwrap_or(ctx.input.principal_cents);
                let mod_sum: i64 = state.bills
                    .iter()
                    .skip(ctx.onboarding_unpaid_count)
                    .map(|b| b.balance_mod_cents)
                    .fold(0i64, i64::saturating_add);
                let expected_prin = base_sched_prin
                    .saturating_add(mod_sum)
                    .saturating_add(amort.prin_asked_on_last_due)
                    .max(0);
                let sched_prin_sum: i64 = state.bills
                    .iter()
                    .skip(ctx.onboarding_unpaid_count)
                    .map(|b| b.scheduled_principal_cents)
                    .fold(0i64, i64::saturating_add);
                let mut prin_surplus = (sched_prin_sum - expected_prin).max(0);
                if prin_surplus > 0 {
                    for (b, &(_, d)) in state.bills
                        .iter_mut()
                        .zip(ctx.bill_dates.iter())
                        .skip(ctx.onboarding_unpaid_count)
                        .rev()
                    {
                        if prin_surplus <= 0 {
                            break;
                        }
                        if d <= ctx.snapshot {
                            let p_rem = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                            let p_cut = prin_surplus.min(p_rem);
                            if p_cut > 0 {
                                b.scheduled_principal_cents -= p_cut;
                                prin_surplus -= p_cut;
                            }
                        }
                    }
                }
            }
            // 2. Align the projected final open bill (`d == po_d`) to exact `list_final_cents` (up or down!)
            //    and zero any unpaid bills strictly after `po_d`.
            if !capped_on_snapshot && !due_bills_hold_all {
                if let (Some(po_d), Some(pf_c)) = (proj_po_ymd, list_final_cents) {
                    let shortened = last_nonzero_due.is_some_and(|ld| po_d <= ld);
                    if shortened {
                        let mut fee_trim_proj: Option<(Ymd, i64)> = None;
                        for (b, &(_, d)) in state.bills.iter_mut().zip(ctx.bill_dates.iter()) {
                            if d == po_d && d > ctx.snapshot {
                                if pf_c != b.remaining_due_cents {
                                    // `pf_c` is all that is left then: fees (this bill's own too), interest and principal.
                                    let old_si = b.scheduled_interest_cents;
                                    let old_sp = b.scheduled_principal_cents;
                                    let fees = list_final_fees.min(pf_c);
                                    let new_total = checked_add_i64(b.total_paid_cents, pf_c, "listFinalTotal")?;
                                    let paid_fees_in_total =
                                        if ctx.input.fees_count_toward_delinquency { b.paid_fees_cents } else { 0 };
                                    let rest = new_total - fees - paid_fees_in_total;
                                    let moved = principal_moved_by_fees(d, fees);
                                    let kept_sp = b.scheduled_principal_cents + moved;
                                    let int = b.paid_interest_cents + list_final_int.min(pf_c - fees);
                                    let extra_is_int = rest - kept_sp;
                                    let new_si = if new_total > b.total_due_cents && extra_is_int >= old_si.min(int) {
                                        extra_is_int
                                    } else if b.total_paid_cents == 0 {
                                        int
                                    } else {
                                        old_si.min(int)
                                    };
                                    b.scheduled_interest_cents = new_si;
                                    b.scheduled_principal_cents = (rest - new_si).max(0);
                                    b.total_due_cents = new_total;
                                    b.remaining_due_cents = pf_c;
                                    b.closing_balance_cents = 0;
                                    if !ctx.input.fees_count_toward_delinquency {
                                        let sp_added = (b.scheduled_principal_cents - old_sp).max(0);
                                        let trim = moved.min(sp_added);
                                        if trim > 0 {
                                            fee_trim_proj = Some((d, trim));
                                        }
                                    }
                                    cls.total_scheduled_interest_cents =
                                        (cls.total_scheduled_interest_cents - old_si + b.scheduled_interest_cents).max(0);
                                }
                            } else if d > po_d && b.total_paid_cents == 0 && b.total_due_cents > 0 {
                                cls.total_scheduled_interest_cents =
                                    (cls.total_scheduled_interest_cents - b.scheduled_interest_cents).max(0);
                                b.opening_balance_cents = 0;
                                b.scheduled_interest_cents = 0;
                                b.scheduled_principal_cents = 0;
                                b.total_due_cents = 0;
                                b.remaining_due_cents = 0;
                                b.closing_balance_cents = 0;
                                b.status = "PAID".into();
                            }
                        }
                        let mut trimmed_by_parts = 0i64;
                        if fees_before_prin_trim {
                            for (eb, &(_, eb_d)) in state.bills.iter_mut().zip(ctx.bill_dates.iter()) {
                                if eb_d < po_d && eb.total_due_cents > 0 && eb.scheduled_fees_cents > 0 {
                                    let excess = (eb
                                        .scheduled_fees_cents
                                        .saturating_add(eb.scheduled_interest_cents)
                                        .saturating_add(eb.scheduled_principal_cents)
                                        - eb.total_due_cents)
                                        .max(0);
                                    let cut = excess.min(eb.scheduled_fees_cents).min(eb.scheduled_principal_cents);
                                    if cut > 0 {
                                        eb.scheduled_principal_cents -= cut;
                                        trimmed_by_parts = trimmed_by_parts.saturating_add(cut);
                                    }
                                }
                            }
                        }
                        if let Some((last_d, trim_total)) = fee_trim_proj {
                            let mut to_trim = (trim_total - trimmed_by_parts).max(0);
                            if to_trim > 0 {
                                for (eb, &(_, eb_d)) in state.bills.iter_mut().zip(ctx.bill_dates.iter()) {
                                    if to_trim <= 0 {
                                        break;
                                    }
                                    if eb_d < last_d && eb.late_fee_credit_cents > 0 {
                                        let avail = (eb.scheduled_principal_cents - eb.paid_principal_cents).max(0);
                                        let cut = eb.late_fee_credit_cents.min(avail).min(to_trim);
                                        eb.scheduled_principal_cents -= cut;
                                        to_trim -= cut;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        // #381 Point 7: If bill adjustments woke a trailing bill (e.g. covered ahead with residual interest),
        // recompute the summary projection against the adjusted bills so it reflects the remaining payment.
        if projected_remaining_payments == 0
            && !cls.is_paid_in_full
            && cls.payoff_quote_cents > 0
            && ctx.cancel_date_as_of.is_none()
            && state
                .bills
                .iter()
                .zip(ctx.bill_dates.iter())
                .any(|(b, &(_, d))| d > ctx.snapshot && b.remaining_due_cents > 0)
        {
            let (po_d, po_f, po_n, _, _) = project(false, state.bills, cls)?;
            projected_payoff_date = po_d;
            projected_final_payment_cents = po_f;
            projected_remaining_payments = po_n;
        }
        (
            projected_payoff_date,
            projected_final_payment_cents,
            projected_remaining_payments,
        )
    };

    let current_payment_cents = state.bills
        .iter()
        .zip(ctx.bill_dates.iter())
        .find(|(b, &(_, d))| d > ctx.snapshot && b.total_due_cents > 0)
        .or_else(|| {
            state.bills
                .iter()
                .zip(ctx.bill_dates.iter())
                .rev()
                .find(|(b, _)| b.total_due_cents > 0)
        })
        .map(|(b, _)| b.total_due_cents)
        .unwrap_or(ctx.initial_pmt);

    // Refresh aggregate DPD & bill counts after section 1b maturity/payoff trims (seed 20261232/38).
    if !cls.is_paid_in_full {
        cls.max_days_past_due = state.bills.iter().map(|b| b.days_past_due).max().unwrap_or(0);
        if cls.max_days_past_due == 0 {
            cls.total_past_due_cents = 0;
        }
        cls.open_bill_count = state.bills
            .iter()
            .zip(ctx.bill_dates.iter())
            .filter(|(b, &(open_ymd, _))| open_ymd <= ctx.snapshot && b.remaining_due_cents > 0)
            .count();
        cls.bills_paid = state.bills
            .iter()
            .filter(|b| b.remaining_due_cents == 0 && b.total_due_cents > 0)
            .count();
        cls.last_satisfied_bill_no = state.bills
            .iter()
            .rev()
            .find(|b| b.remaining_due_cents == 0 && b.total_due_cents > 0)
            .map(|b| b.bill_no);
        // #243: A bill woken by section 1b after classification is the next bill due.
        if cls.next_upcoming_due_date.is_none() {
            cls.next_upcoming_due_date = state.bills
                .iter()
                .zip(ctx.bill_dates.iter())
                .find(|(b, &(_, d))| d >= ctx.snapshot && b.remaining_due_cents > 0)
                .map(|(b, _)| b.due_date.clone());
        }
    }

    let has_applied_modify = !ctx.modifications_records.is_empty();
    // Canonical maturity date (ADR 0016): the term's last scheduled due date.
    let term_last_due = ctx.bill_dates.last().map(|&(_, d)| d);
    let matured_balance_cents = if !cls.is_paid_in_full
        && ctx.cancel_date_as_of.is_none()
        && cls.payoff_quote_cents > 0
        && term_last_due.is_some_and(|ld| ld < ctx.snapshot)
    {
        cls.payoff_quote_cents
    } else {
        0
    };
    let highlights = ServicingHighlights {
        billing_model: ctx.input.billing_model,
        allocation_strategy: ctx.input.allocation_strategy,
        is_paid_in_full: cls.is_paid_in_full,
        paid_off_date: if cls.is_paid_in_full { state.paid_off_date.map(|d| d.to_iso()) } else { None },
        is_past_due: cls.max_days_past_due > 0 && !cls.is_paid_in_full,
        days_past_due: if cls.is_paid_in_full { 0 } else { cls.max_days_past_due },
        has_open_bills: cls.open_bill_count > 0 && !cls.is_paid_in_full,
        open_bill_count: if cls.is_paid_in_full { 0 } else { cls.open_bill_count },
        has_overpayment: *state.total_overpayment_cents > 0,
        overpayment_cents: *state.total_overpayment_cents,
        has_rate_overrides: !ctx.input.rate_overrides.is_empty()
            || ctx.applied_rate_changes > 0
            || has_applied_modify,
        has_payment_overrides: !ctx.input.payment_overrides.is_empty()
            || ctx.applied_payment_changes > 0
            || has_applied_modify,
        has_balance_modifications: !ctx.input.balance_modifications.is_empty()
            || ctx.total_capitalized_principal_cents > 0,
        has_term_extension: ctx.input.term_extension_months > 0
            || ctx.applied_term_changes > 0
            || has_applied_modify,
        has_fees: !ctx.input.per_term_fees.is_empty() || !ctx.input.fees.is_empty() || ctx.input.origination_fee_cents > 0,
        has_refunds: ctx.total_refunded_cents > 0,
        payment_frequency: ctx.active_freq,
        has_interest_only: ctx.input.interest_only_periods > 0 || ctx.active_io_periods > 0,
        has_balloon: ctx.balloon_cents > 0,
        has_skipped_periods: !ctx.skipped_set.is_empty(),
        has_due_date_overrides: !ctx.input.due_date_overrides.is_empty() || ctx.applied_due_date_changes > 0,
        has_pre_bill_days: ctx.input.pre_bill_days > 0,
        accrual_suspended: ctx.accrual_suspended_as_of_snapshot,
        is_canceled: ctx.cancel_date_as_of.is_some(),
        matured_balance_cents,
    };

    let total_paid_cents = checked_add_i64(
        checked_add_i64(cls.total_paid_principal, cls.total_paid_interest, "totalPaidCents")?,
        cls.total_paid_fees,
        "totalPaidCents",
    )?;
    let late_fee_credit_cents: i64 = state.bills
        .iter()
        .map(|b| b.late_fee_credit_cents)
        .fold(0i64, i64::saturating_add);
    if !cls.is_paid_in_full && late_fee_credit_cents > 0 {
        for (dep_id, d, bill_no, cents) in ctx.late_fee_credits.iter() {
            state.warnings.push(ServicingWarning {
                code: "LATE_FEE_COUNTED_ON_BILL".into(),
                id: Some(dep_id.clone()),
                date: Some(d.to_iso()),
                message: format!(
                    "{} of payment {} paid a late fee and was also counted toward bill {}. The bill is closed, but the balance still includes that {}.",
                    fmt_usd(*cents), dep_id, bill_no, fmt_usd(*cents)
                ),
            });
        }
    }
    let summary = ServicingSummary {
        late_fee_credit_cents,
        regular_payment_cents: ctx.initial_pmt,
        remaining_principal_cents: cls.remaining_principal,
        total_scheduled_interest_cents: cls.total_scheduled_interest_cents,
        total_scheduled_fees_cents: cls.total_scheduled_fees_cents,
        total_paid_cents,
        total_paid_principal_cents: cls.total_paid_principal,
        total_paid_interest_cents: cls.total_paid_interest,
        total_paid_fees_cents: cls.total_paid_fees,
        unpaid_fees_cents: cls.unpaid_fees_now,
        total_interest_adjustments_cents: ctx.total_interest_adjustments_cents,
        total_refunded_cents: ctx.total_refunded_cents,
        total_forgiven_cents: ctx.total_forgiven_cents,
        written_off_small_balance_cents: cls.written_off_small_balance_cents,
        total_past_due_cents: if cls.is_paid_in_full { 0 } else { cls.total_past_due_cents },
        unallocated_overpayment_cents: *state.total_overpayment_cents,
        payoff_quote_cents: cls.payoff_quote_cents,
        accrued_interest_to_snapshot_cents: cls.accrued_interest_to_snapshot_cents,
        per_diem_micro_cents: cls.per_diem_micro_cents,
        payoff_accrual_principal_cents: if cls.is_paid_in_full { 0 } else { cls.payoff_accrual_principal_cents },
        last_satisfied_bill_no: cls.last_satisfied_bill_no,
        next_upcoming_due_date: if cls.is_paid_in_full { None } else { cls.next_upcoming_due_date.clone() },
        bills_paid: cls.bills_paid,
        bills_total: state.bills.len(),
        projected_payoff_date,
        projected_final_payment_cents,
        projected_remaining_payments,
        unused_interest_credit_cents: *state.unused_interest_credit_cents,
        held_early_payments_cents: *state.held_early_payments_cents,
        current_payment_cents,
        unearned_interest_paid_cents: cls.unearned_interest_paid_cents,
        set_aside_cents: if cls.is_paid_in_full { 0 } else { *state.set_aside_cents },
        origination_fee_rebate_cents: cls.origination_fee_rebate_cents,
        maturity_date: term_last_due.map(|d| d.to_iso()),
    };


    Ok((highlights, summary))
}
