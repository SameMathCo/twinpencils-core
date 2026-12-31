use super::*;
use crate::calendar::{encode_us30_anchor, resolve_rate_millionths, us30_period_clamps_31st, DayCountConvention};
use crate::date::Ymd;
use crate::servicing::{BillingModel, ServicingChange, ServicingEvaluationReport, ServicingLoanInput};

/// Independent non-circular Regulation Z Appendix J PV equation check (#209).
/// Recomputes unit-periods directly from Appendix J (b)(3)–(b)(5) without calling `tila.rs`,
/// catching single-payment compounding bugs and ±0.02%+ APR tampering.
pub(super) fn verify_tila_appendix_j(
    input: &ServicingLoanInput,
    report: &ServicingEvaluationReport,
) -> bool {
    let t = &report.tila;
    if t.payment_schedule.is_empty() || t.amount_financed_cents <= 0 {
        return true;
    }
    let Some(start) = Ymd::parse(&input.start_date) else {
        return false;
    };
    let as_known = input.as_known_on_date.as_deref().and_then(Ymd::parse);
    let initial_af = input.principal_cents.saturating_sub(input.origination_fee_cents);
    if initial_af <= 0 {
        return true;
    }
    let mut advances: Vec<(Ymd, i64)> = vec![(start, initial_af)];
    for bm in &input.balance_modifications {
        if !bm.planned_at_origination || bm.amount_cents <= 0 {
            continue;
        }
        if let (Some(cutoff), Some(ed_s)) = (as_known, bm.entered_date.as_deref()) {
            if Ymd::parse(ed_s).is_some_and(|ed| ed > cutoff) {
                continue;
            }
        }
        if let Some(d) = Ymd::parse(&bm.effective_date) {
            if d >= start {
                advances.push((d, bm.amount_cents));
            }
        }
    }
    let mut all_dates: Vec<Ymd> = Vec::with_capacity(t.payment_schedule.len());
    let mut payments: Vec<(Ymd, i64)> = Vec::new();
    for r in &t.payment_schedule {
        let Some(d) = Ymd::parse(&r.payment_date) else {
            return false;
        };
        all_dates.push(d);
        if r.payment_amount_cents > 0 {
            payments.push((d, r.payment_amount_cents));
        }
    }
    if payments.is_empty() {
        return t.annual_percentage_rate_pct == 0.0;
    }
    let total_adv: i128 = advances.iter().map(|&(_, a)| a as i128).sum();
    let total_pmt: i128 = payments.iter().map(|&(_, p)| p as i128).sum();
    if total_pmt <= total_adv {
        return t.annual_percentage_rate_pct == 0.0;
    }
    let step_back = |due: Ymd, months: i32, day: u8| -> Ymd {
        let total = due.year * 12 + due.month as i32 - 1 - months;
        let (y, m) = (total.div_euclid(12), (total.rem_euclid(12) + 1) as u8);
        Ymd::new(y, m, day.min(crate::date::days_in_month(y, m))).unwrap()
    };
    type DatedFlow = (u32, f64, i64);
    let (adv_tf, pmt_tf, ppy): (Vec<DatedFlow>, Vec<DatedFlow>, f64) =
        if advances.len() == 1 && payments.len() == 1 && payments[0].0 > start {
            // Appendix J (b)(4)(ii) and (b)(5)(v)-(vii) written independently
            let due = payments[0].0;
            let mut m = (due.year - start.year) * 12 + due.month as i32 - start.month as i32;
            let whole = m > 0
                && (step_back(due, m, due.day) == start
                    || start.add_months(m, Some(start.day)) == due);
            if !whole && step_back(due, m, due.day) < start {
                m -= 1;
            }
            let (tu, fu, per_y) = if m < 12 {
                let py = if whole {
                    12.0 / m as f64
                } else {
                    365.0 / start.days_between(due) as f64
                };
                (1u32, 0.0f64, py)
            } else {
                let yrs = m / 12;
                if whole {
                    (yrs as u32, (m % 12) as f64 / 12.0, 1.0)
                } else {
                    let rest = start.days_between(step_back(due, yrs * 12, due.day)).max(0);
                    (yrs as u32 + (rest / 365) as u32, (rest % 365) as f64 / 365.0, 1.0)
                }
            };
            (vec![(0, 0.0, advances[0].1)], vec![(tu, fu, payments[0].1)], per_y)
        } else {
            let per_y = input.payment_frequency.periods_per_year();
            let is_last = |d: &Ymd| d.day == crate::date::days_in_month(d.year, d.month);
            let units_from_start = |d: Ymd, series_ref: &[Ymd]| -> (u32, f64) {
                if d <= start {
                    return (0, 0.0);
                }
                let days = start.days_between(d).max(0);
                let mpu = 12.0 / per_y;
                let whole_m = (mpu - mpu.round()).abs() < 1e-9 && (1.0..=12.0).contains(&mpu.round());
                if whole_m || (per_y - 24.0).abs() < 1e-9 {
                    let day = if series_ref.len() > 1 && series_ref.iter().all(is_last) {
                        31
                    } else {
                        let usual = series_ref.iter().map(|x| x.day).max().unwrap_or(d.day);
                        if d.month == 2 && is_last(&d) && (usual == 29 || usual == 30) {
                            usual
                        } else {
                            d.day
                        }
                    };
                    let mut m = ((d.year - start.year) * 12 + d.month as i32 - start.month as i32).max(0);
                    while m > 0 && step_back(d, m, day) < start {
                        m -= 1;
                    }
                    let left = if m == 0 {
                        days
                    } else {
                        start.days_between(step_back(d, m, day)).max(0)
                    };
                    if mpu < 11.5 {
                        let unit = (30.0 * mpu).round() as i64;
                        let n = 30 * m as i64 + left;
                        ((n / unit) as u32, (n % unit) as f64 / unit as f64)
                    } else {
                        let years = m / 12;
                        if left == 0 {
                            (years as u32, (m % 12) as f64 / 12.0)
                        } else {
                            let rest = if years == 0 {
                                days
                            } else {
                                start.days_between(step_back(d, years * 12, day)).max(0)
                            };
                            (years as u32 + (rest / 365) as u32, (rest % 365) as f64 / 365.0)
                        }
                    }
                } else {
                    match per_y.round() as i64 {
                        13 => ((days / 28) as u32, (days % 28) as f64 / 28.0),
                        26 => ((days / 14) as u32, (days % 14) as f64 / 14.0),
                        52 => ((days / 7) as u32, (days % 7) as f64 / 7.0),
                        _ => {
                            let u = days as f64 * per_y / 365.0;
                            (u.floor() as u32, u.fract().clamp(0.0, 1.0 - 1e-12))
                        }
                    }
                }
            };
            // Appendix J (c)(1) independent check for regular twice-a-month schedules (#213):
            // equal unit-period spacing (t0 + k, f0) from the first payment's even-parity measuring day.
            let months_apart = |a: Ymd, b: Ymd| 12 * (b.year - a.year) + b.month as i32 - a.month as i32;
            let parity_range = |sub: &[Ymd]| -> Option<(i32, i32)> {
                if !sub.windows(2).all(|w| months_apart(w[0], w[1]) == 1) {
                    return None;
                }
                let max_d = sub.iter().map(|x| x.day).max()?;
                if !sub.iter().all(|x| x.day == max_d.min(crate::date::days_in_month(x.year, x.month))) {
                    return None;
                }
                if sub.len() == 1 && sub[0].month == 2 && is_last(&sub[0]) {
                    Some((sub[0].day as i32, 30))
                } else {
                    let tgt = max_d.min(30) as i32;
                    Some((tgt, tgt))
                }
            };
            let even_dates: Vec<Ymd> = all_dates.iter().copied().step_by(2).collect();
            let odd_dates: Vec<Ymd> = all_dates.iter().copied().skip(1).step_by(2).collect();
            let is_reg_semi = (per_y - 24.0).abs() < 1e-9
                && all_dates.len() >= 2
                && all_dates[0] >= start
                && all_dates.windows(2).all(|w| w[0] < w[1])
                && match (parity_range(&even_dates), parity_range(&odd_dates)) {
                    (Some((e_lo, e_hi)), Some((o_lo, o_hi))) => (e_lo..=e_hi).any(|te| {
                        (o_lo..=o_hi).any(|to| {
                            all_dates.windows(2).enumerate().all(|(i, w)| {
                                let (ta, tb) = if i % 2 == 0 { (te, to) } else { (to, te) };
                                (13..=17).contains(&(30 * months_apart(w[0], w[1]) + tb - ta))
                            })
                        })
                    }),
                    _ => false,
                };
            let semi_t0 = if is_reg_semi {
                Some(units_from_start(all_dates[0], &even_dates))
            } else {
                None
            };
            let units_for = |d: Ymd| -> (u32, f64) {
                if d <= start {
                    return (0, 0.0);
                }
                if let Some((t0, f0)) = semi_t0 {
                    if let Some(k) = all_dates.iter().position(|&x| x == d) {
                        return (t0 + k as u32, f0);
                    }
                }
                units_from_start(d, &all_dates)
            };
            let a_tf = advances
                .iter()
                .map(|&(d, a)| {
                    let (w, f) = units_for(d);
                    (w, f, a)
                })
                .collect();
            let p_tf = payments
                .iter()
                .map(|&(d, p)| {
                    let (tu, fu) = units_for(d);
                    (tu, fu, p)
                })
                .collect();
            (a_tf, p_tf, per_y)
        };
    let pv = |series: &[(u32, f64, i64)], r: f64| -> f64 {
        let mut s = 0.0;
        let base = 1.0 + r;
        for &(tu, fu, amt) in series {
            let denom = (1.0 + fu * r) * base.powi(tu as i32);
            if denom.is_finite() && denom > 0.0 {
                s += amt as f64 / denom;
            }
        }
        s
    };
    let net_diff = |r: f64| pv(&pmt_tf, r) - pv(&adv_tf, r);
    let apr = t.annual_percentage_rate_pct;
    if !apr.is_finite() || apr < 0.0 {
        return false;
    }
    let tol = (total_adv as f64) * 1e-12 + 1e-2;
    let r_lo = ((apr - 0.01).max(0.0)) / (100.0 * ppy);
    let r_hi = (apr + 0.01) / (100.0 * ppy);
    net_diff(r_lo) >= -tol && net_diff(r_hi) <= tol
}

/// Independent day-by-day accrual sanity check (#145 Nice-to-have #5).
/// Walks 1 day at a time from `start` to `snapshot` using pure `year_fraction(d, d+1, conv)`
/// rational arithmetic without reusing servicing accrual helpers, catching silent interest
/// wipeouts (like #141) or missed accrual (like #140 / #143).
pub(super) fn verify_daily_accrual_sanity(
    input: &ServicingLoanInput,
    report: &ServicingEvaluationReport,
) -> (bool, String) {
    let s = &report.summary;
    if input.opening.is_some()
        || input.interest_only_periods > 0
        || input.credit_unused_days_on_payoff.is_on()
        || input.small_balance_cents > 0
        || s.origination_fee_rebate_cents > 0
        || s.total_forgiven_cents > 0
        || s.written_off_small_balance_cents > 0
        || !input.interest_adjustments.is_empty()
        || !input.rate_overrides.is_empty()
        || input.rate_floor_bps.is_some()
        || input.rate_cap_bps.is_some()
        || input.accrual_suspended_from_opening_check()
        || input.deposits.iter().any(|d| d.returned_date.is_some() || !d.refunds.is_empty() || d.is_adhoc_refund)
        || input.changes.iter().any(|c| {
            matches!(
                c,
                ServicingChange::Cancel { .. }
                    | ServicingChange::Forgive { .. }
                    | ServicingChange::Modify { .. }
                    | ServicingChange::AddToPrincipal { .. }
                    | ServicingChange::SetAside { .. }
                    | ServicingChange::Skip { .. }
                    | ServicingChange::Rate { .. }
                    | ServicingChange::Frequency { .. }
                    | ServicingChange::AccrualSuspend { .. }
                    | ServicingChange::AccrualResume { .. }
                    | ServicingChange::ReAge { .. }
            )
        })
        || !matches!(
            input.convention,
            DayCountConvention::Actual360
                | DayCountConvention::Actual365
                | DayCountConvention::ActualActual
                | DayCountConvention::ActualActualIcma
                | DayCountConvention::Thirty360
                | DayCountConvention::Thirty360Us
        )
    {
        return (true, String::new());
    }
    let (Some(start), Some(snapshot)) =
        (Ymd::parse(&input.start_date), Ymd::parse(&input.snapshot_date))
    else {
        return (true, String::new());
    };
    let span = start.days_between(snapshot);
    if !(0..=1500).contains(&span) {
        return (true, String::new());
    }
    let Ok(rate_m) = resolve_rate_millionths(input.annual_rate_bps, input.annual_rate_pct) else {
        return (true, String::new());
    };
    if rate_m <= 0 {
        return (true, String::new());
    }
    // Build net principal change map by date (balance modifications + principal payments).
    let mut delta_by_day: std::collections::BTreeMap<Ymd, i64> = std::collections::BTreeMap::new();
    for bm in &input.balance_modifications {
        if let Some(d) = Ymd::parse(&bm.effective_date) {
            if d >= start && d <= snapshot {
                *delta_by_day.entry(d).or_insert(0) += bm.amount_cents;
            }
        }
    }
    let mut applied_deposits = 0i64;
    for t in report.deposit_traces.iter().filter(|t| t.active && t.applied_as_of_snapshot) {
        if t.held_until_due_date.is_some() {
            continue;
        }
        if let Some(d) = Ymd::parse(&t.effective_date) {
            if d <= snapshot {
                *delta_by_day.entry(d.max(start)).or_insert(0) -= t.allocated_principal_cents;
                applied_deposits += 1;
            }
        }
    }
    let mut bal = input.principal_cents;
    let mut cur = start;
    // Exact daily rational accumulator in units of `1 / (1_000_000 * 360 * 365 * 366)` — use `f64`?
    // Keep it 100% integer exact via `i128` using denominator `1_000_000 * common_den` (`360/365/366`).
    let mut acc_360 = 0i128;
    let mut acc_365 = 0i128;
    let mut acc_366 = 0i128;
    let mut acc_other_f64 = 0.0f64;
    let last_due = report.bills.last().and_then(|b| Ymd::parse(&b.due_date));
    let mut post_mat_360 = 0i128;
    let mut post_mat_365 = 0i128;
    let mut post_mat_366 = 0i128;
    let mut post_mat_other_f64 = 0.0f64;
    let is_monthly_or_semi = matches!(
        input.payment_frequency,
        crate::servicing::PaymentFrequency::Monthly
            | crate::servicing::PaymentFrequency::SemiMonthly
    );
    let base_anchor_day = input
        .due_day
        .or_else(|| input.first_due_date.as_deref().and_then(Ymd::parse).map(|d| d.day))
        .unwrap_or(start.day);
    let base_anchor_day =
        input.payment_frequency.month_end_due_day(input.convention, base_anchor_day, first_due_days(input));
    let first_due_daily = report.bills.first().and_then(|b| Ymd::parse(&b.due_date));
    let anchor_for_daily = if input.convention == DayCountConvention::Thirty360Us {
        Some(encode_us30_anchor(
            if is_monthly_or_semi { base_anchor_day } else { 0 },
            if is_monthly_or_semi {
                us30_period_clamps_31st(start, first_due_daily, base_anchor_day)
            } else {
                base_anchor_day >= 30
            },
        ))
    } else {
        is_monthly_or_semi.then_some(base_anchor_day)
    };
    let mut anchor_transitions: Vec<(Ymd, u8)> = Vec::new();
    if is_monthly_or_semi {
        let encode_daily = |from: Ymd, due: Option<Ymd>, day: u8| -> u8 {
            if input.convention == DayCountConvention::Thirty360Us {
                encode_us30_anchor(day, us30_period_clamps_31st(from, due, day))
            } else {
                day
            }
        };
        let mut moved_daily: std::collections::HashMap<Ymd, u8> = std::collections::HashMap::new();
        for ch in &input.changes {
            if let ServicingChange::DueDate {
                effective_date,
                entered_date,
                due_date,
                new_due_date,
                due_day,
                ..
            } = ch
            {
                let known = entered_date
                    .as_deref()
                    .is_none_or(|ed| Ymd::parse(ed).is_some_and(|d| d <= snapshot));
                if let (Some(eff_d), Some(td), Some(new_d)) = (
                    Ymd::parse(effective_date),
                    Ymd::parse(due_date),
                    Ymd::parse(new_due_date),
                ) {
                    if known && eff_d <= snapshot && td >= eff_d {
                        moved_daily.insert(new_d, due_day.unwrap_or(new_d.day));
                    }
                }
            }
        }
        let dues_daily: Vec<Ymd> = report
            .bills
            .iter()
            .filter_map(|b| Ymd::parse(&b.due_date))
            .collect();
        let (days_daily, post_a_daily) =
            period_due_days(input, &dues_daily, 0, base_anchor_day, base_anchor_day, &moved_daily);
        if dues_daily.is_empty() {
            if let Some(a0) = anchor_for_daily {
                anchor_transitions.push((start, a0));
            }
        } else {
            let mut prev_code: Option<u8> = None;
            for (k, (&due, day)) in dues_daily.iter().zip(days_daily.iter().copied()).enumerate() {
                let from = if k == 0 { start } else { dues_daily[k - 1] };
                let c = encode_daily(from, Some(due), day);
                if prev_code != Some(c) {
                    anchor_transitions.push((from, c));
                    prev_code = Some(c);
                }
            }
            let last_d = *dues_daily.last().unwrap();
            let post_code = encode_daily(last_d, None, post_a_daily);
            if prev_code != Some(post_code) {
                anchor_transitions.push((last_d, post_code));
            }
        }
    }
    let ppy_for_daily = input.payment_frequency.periods_per_year_u32();
    while cur < snapshot {
        if let Some(delta) = delta_by_day.get(&cur) {
            bal = (bal + *delta).max(0);
        }
        let next = cur.add_days(1);
        let anc_here = anchor_transitions
            .iter()
            .rev()
            .find(|&&(d, _)| d <= cur)
            .map(|&(_, c)| c)
            .or(anchor_for_daily);
        let (num, den) = if input.convention == DayCountConvention::ActualActualIcma {
            // Independent non-circular ICMA single-day oracle (#205): never calls year_fraction_icma.
            if ppy_for_daily == 52 || ppy_for_daily == 26 {
                (1i128, 364i128)
            } else {
                let anc = anc_here.unwrap_or(start.day).clamp(1, 31);
                let cur_dim = crate::date::days_in_month(cur.year, cur.month);
                let cur_b = Ymd::new(cur.year, cur.month, anc.min(cur_dim)).unwrap_or(cur);
                let shifted_boundary = |year: i32, month: u8, delta: i32| -> Option<Ymd> {
                    let total = year.checked_mul(12)?.checked_add(month as i32 - 1)?.checked_add(delta)?;
                    let y = total.div_euclid(12);
                    if !(1..=9999).contains(&y) {
                        return None;
                    }
                    let m = (total.rem_euclid(12) + 1) as u8;
                    let d = anc.min(crate::date::days_in_month(y, m));
                    Ymd::new(y, m, d)
                };
                let period_days = if cur < cur_b {
                    shifted_boundary(cur.year, cur.month, -1)
                        .map(|prev_b| prev_b.days_between(cur_b))
                        .unwrap_or(cur_dim as i64)
                } else {
                    shifted_boundary(cur.year, cur.month, 1)
                        .map(|next_b| cur_b.days_between(next_b))
                        .unwrap_or(cur_dim as i64)
                }
                .max(1) as i128;
                (1i128, 12i128 * period_days)
            }
        } else {
            crate::calendar::year_fraction_with_anchor(
                cur,
                next,
                input.convention,
                anc_here,
                ppy_for_daily,
            )
        };
        if bal > 0 && num > 0 && den > 0 {
            let term = (bal as i128) * (rate_m as i128) * num;
            match den {
                360 => {
                    acc_360 += term;
                    if last_due.is_some_and(|ld| cur >= ld) {
                        post_mat_360 += term;
                    }
                }
                365 => {
                    acc_365 += term;
                    if last_due.is_some_and(|ld| cur >= ld) {
                        post_mat_365 += term;
                    }
                }
                366 => {
                    acc_366 += term;
                    if last_due.is_some_and(|ld| cur >= ld) {
                        post_mat_366 += term;
                    }
                }
                _ => {
                    let contrib = (term as f64) / ((den as f64) * 1_000_000.0);
                    acc_other_f64 += contrib;
                    if last_due.is_some_and(|ld| cur >= ld) {
                        post_mat_other_f64 += contrib;
                    }
                }
            }
        }
        cur = next;
    }
    let total_daily_cents = ((acc_360 as f64) / (360.0 * 1_000_000.0)
        + (acc_365 as f64) / (365.0 * 1_000_000.0)
        + (acc_366 as f64) / (366.0 * 1_000_000.0)
        + acc_other_f64)
        .round() as i64;
    let post_mat_daily_cents = ((post_mat_360 as f64) / (360.0 * 1_000_000.0)
        + (post_mat_365 as f64) / (365.0 * 1_000_000.0)
        + (post_mat_366 as f64) / (366.0 * 1_000_000.0)
        + post_mat_other_f64)
        .round() as i64;
    let actual_total_int = s
        .total_paid_interest_cents
        .saturating_add(s.accrued_interest_to_snapshot_cents)
        .saturating_sub(s.unearned_interest_paid_cents);

    match input.billing_model {
        BillingModel::DailySimpleInterest => {
            let tol = 3i64.max(applied_deposits + report.bills.len() as i64 + 2);
            if (actual_total_int - total_daily_cents).abs() > tol {
                return (
                    false,
                    format!(
                        "Independent day-by-day DSI accrual sanity check failed: actual total interest {}¢ vs daily {}¢ (tol ±{}¢).",
                        actual_total_int, total_daily_cents, tol
                    ),
                );
            }
        }
        BillingModel::Amortized | BillingModel::MonthlyOnBalance => {
            // Post-maturity killer (#141): when snapshot is strictly after the last due date,
            // verify that post-maturity accrual wasn't wiped out!
            if post_mat_daily_cents > 25 && actual_total_int + (applied_deposits + report.bills.len() as i64 + 25) < total_daily_cents {
                // A bill's interest, but never more than the lowest balance held in its month would earn (#159):
                // principal paid early lowers every later month, while bills keep listing the contract schedule.
                // Exclude the final bill because post-maturity interest is already appended to `bills.last()`.
                // With `DUE_DATE` (#178) a month runs only on principal that no earlier bill has asked for:
                // `open` is what those bills asked for and is still unpaid.
                let from_due_date = input.billing_model == BillingModel::MonthlyOnBalance
                    && input.regular_payments_count_from == crate::servicing::RegularPaymentCountRule::DueDate;
                let mut open = 0i64;
                let mut pays_open: std::collections::BTreeMap<Ymd, i64> = std::collections::BTreeMap::new();
                for t in report.deposit_traces.iter().filter(|t| t.active && t.applied_as_of_snapshot) {
                    let principal_only = input
                        .deposits
                        .iter()
                        .any(|d| d.id == t.deposit_id && d.apply_to.len() == 1 && d.apply_to[0] == "PRINCIPAL");
                    if let Some(d) = Ymd::parse(&t.effective_date).filter(|_| !principal_only) {
                        *pays_open.entry(d).or_insert(0) += t.allocated_principal_cents;
                    }
                }
                let mut sched_int = 0i64;
                let mut held = input.principal_cents;
                let mut from = start;
                let mut moves = delta_by_day.iter().peekable();
                for b in &report.bills[..report.bills.len().saturating_sub(1)] {
                    let Some(due) = Ymd::parse(&b.due_date) else {
                        continue;
                    };
                    let mut lowest = held - open;
                    while let Some((d, &delta)) = moves.next_if(|&(&d, _)| d < due) {
                        held = (held + delta).max(0);
                        open = (open - pays_open.get(d).copied().unwrap_or(0)).clamp(0, held);
                        lowest = lowest.min(held - open);
                    }
                    let (mut num, mut den) = crate::calendar::year_fraction_with_anchor(
                        from,
                        due,
                        input.convention,
                        anchor_for_daily,
                        ppy_for_daily,
                    );
                    if input.billing_model == BillingModel::MonthlyOnBalance
                        && !input.partial_months.period_length_is_by_days()
                        && ppy_for_daily > 0
                        && den > 0
                        && num.saturating_mul(ppy_for_daily as i128) > den
                    {
                        num = 1;
                        den = ppy_for_daily as i128;
                    }
                    let earned = if den > 0 {
                        ((lowest as i128) * (rate_m as i128) * num / (den * 1_000_000)) as i64
                    } else {
                        0
                    };
                    sched_int = sched_int.saturating_add(b.scheduled_interest_cents.min(earned));
                    if from_due_date {
                        let principal_before: i64 = b
                            .payments
                            .iter()
                            .filter(|p| Ymd::parse(&p.effective_date).is_some_and(|d| d < due))
                            .map(|p| p.allocated_principal_cents)
                            .sum();
                        let asked = b.scheduled_interest_cents + b.scheduled_principal_cents + b.cut_cents - principal_before;
                        open = (open + (asked - earned).max(0)).min(held);
                    }
                    from = due;
                }
                let floor_int = sched_int.saturating_add(post_mat_daily_cents).saturating_sub(applied_deposits * 2 + report.bills.len() as i64 * 3 + 25);
                if actual_total_int < floor_int && s.remaining_principal_cents > 0 {
                    return (
                        false,
                        format!(
                            "Independent post-maturity day-by-day accrual sanity check failed: actual total interest {}¢ < expected floor {}¢ (postMatDaily={}¢).",
                            actual_total_int, floor_int, post_mat_daily_cents
                        ),
                    );
                }
            }
        }
    }
    (true, String::new())
}

#[cfg(test)]
mod due_date_floor {
    //! `regularPaymentsCountFrom: 'DUE_DATE'`: the floor accepts a right report and still refuses one whose interest after the last due date is gone (#141, #323).
    use super::verify_daily_accrual_sanity;
    use crate::servicing::{evaluate_servicing_loan, ServicingLoanInput};

    fn check(snapshot: &str, taken_out: i64) -> (i64, bool) {
        let input: ServicingLoanInput = serde_json::from_value(serde_json::json!({
            "id": "L", "name": "L", "startDate": "2026-01-01", "principalCents": 1_000_000, "annualRatePct": 12.0, "termMonths": 3,
            "billingModel": "MONTHLY_ON_BALANCE", "regularPaymentsCountFrom": "DUE_DATE", "convention": "THIRTY_360",
            "allocationStrategy": "FIFO", "roundingMode": "ROUND_HALF_UP", "snapshotDate": snapshot,
            "deposits": [{ "id": "E", "effectiveDate": "2026-02-20", "amountCents": 200_000, "applyTo": ["PRINCIPAL"] }]
        }))
        .expect("input");
        let mut report = evaluate_servicing_loan(&input).expect("report");
        let interest = report.summary.total_paid_interest_cents + report.summary.accrued_interest_to_snapshot_cents;
        report.summary.accrued_interest_to_snapshot_cents -= taken_out;
        (interest, verify_daily_accrual_sanity(&input, &report).0)
    }

    #[test]
    fn accepts_the_right_interest() {
        for (snapshot, interest) in [("2026-04-11", 18_714), ("2026-05-01", 24_047), ("2026-07-01", 40_047)] {
            assert_eq!(check(snapshot, 0), (interest, true), "{snapshot}");
        }
    }

    #[test]
    fn refuses_a_report_without_the_interest_after_the_last_due_date() {
        for (snapshot, after) in [("2026-05-01", 8_000), ("2026-07-01", 24_000)] {
            assert!(!check(snapshot, after).1, "{snapshot}");
        }
    }
}

