//! Truth in Lending Act (TILA / Regulation Z) disclosure & actuarial APR solver.
//! Solves the Federal Reserve Regulation Z Appendix J General Equation:
//! `AmountFinanced = sum_k payment_k / ((1 + f_k * i) * (1 + i)^t_k)`
//! using bracketed bisection to 0.0001% precision, honoring actual payment dates
//! (`generate_tila_disclosure_dated`) as well as equal-period schedules (`generate_tila_disclosure`).

use crate::date::{days_in_month, Ymd};
use crate::{checked_add_i64, checked_sub_i64, MAX_MONETARY_CENTS};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TilaPaymentRow {
    pub payment_number: u32,
    pub payment_date: String,
    pub payment_amount_cents: i64,
    pub principal_cents: i64,
    pub interest_cents: i64,
    pub fees_cents: i64,
    pub balance_cents: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TilaDisclosure {
    pub annual_percentage_rate_pct: f64,
    pub annual_percentage_rate_bps: i64,
    pub finance_charge_cents: i64,
    pub amount_financed_cents: i64,
    pub total_of_payments_cents: i64,
    pub prepaid_finance_charge_cents: i64,
    pub payment_count: usize,
    pub payment_schedule: Vec<TilaPaymentRow>,
    pub formatted_document: String,
}

/// Step backward `months` calendar months from `due` targeting `day` (clamped to month end on short months).
fn step_back_months(due: Ymd, months: i32, day: u8) -> Ymd {
    let total = due.year * 12 + due.month as i32 - 1 - months;
    let (y, m) = (total.div_euclid(12), (total.rem_euclid(12) + 1) as u8);
    Ymd::new(y, m, day.min(days_in_month(y, m))).unwrap()
}

/// Appendix J (b)(3)(iv): day of the month to measure from for the payment series.
/// - If every payment in `series` falls on the last day of its month, measure month-end to month-end (`31`).
/// - Otherwise, if a February payment lands on Feb 28/29 and the series normally uses the 29th or 30th,
///   measure from that usual day (`29` or `30`).
/// - Payments consistently on the 28th measure from the 28th.
fn measuring_day(payment: Ymd, series: &[Ymd]) -> u8 {
    let is_last = |d: &Ymd| d.day == days_in_month(d.year, d.month);
    if series.len() > 1 && series.iter().all(is_last) {
        return 31;
    }
    let usual = series.iter().map(|d| d.day).max().unwrap_or(payment.day);
    if payment.month == 2 && is_last(&payment) && (usual == 29 || usual == 30) {
        usual
    } else {
        payment.day
    }
}

/// True when `series` pays regularly on the same two days of every month, about half a month apart
/// (e.g. 1st and 16th, 15th and last day, or 12th and 28th across February). Rejects length < 2,
/// duplicate or non-increasing dates, and moved due dates such as 28 -> 31 or 31 -> 30.
fn is_twice_a_month(series: &[Ymd]) -> bool {
    if series.len() < 2 || !series.windows(2).all(|w| w[0] < w[1]) {
        return false;
    }
    let is_last = |d: Ymd| d.day == days_in_month(d.year, d.month);
    let months = |a: Ymd, b: Ymd| 12 * (b.year - a.year) + b.month as i32 - a.month as i32;
    let parity_target_range = |sub: &[Ymd]| -> Option<(i32, i32)> {
        if !sub.windows(2).all(|w| months(w[0], w[1]) == 1) {
            return None;
        }
        let max_d = sub.iter().map(|d| d.day).max()?;
        if !sub.iter().all(|d| d.day == max_d.min(days_in_month(d.year, d.month))) {
            return None;
        }
        if sub.len() == 1 && sub[0].month == 2 && is_last(sub[0]) {
            Some((sub[0].day as i32, 30))
        } else {
            let t = max_d.min(30) as i32;
            Some((t, t))
        }
    };
    let even: Vec<Ymd> = series.iter().copied().step_by(2).collect();
    let odd: Vec<Ymd> = series.iter().copied().skip(1).step_by(2).collect();
    let (Some((e_lo, e_hi)), Some((o_lo, o_hi))) = (parity_target_range(&even), parity_target_range(&odd)) else {
        return false;
    };
    (e_lo..=e_hi).any(|te| {
        (o_lo..=o_hi).any(|to| {
            series.windows(2).enumerate().all(|(i, w)| {
                let (ta, tb) = if i % 2 == 0 { (te, to) } else { (to, te) };
                (13..=17).contains(&(30 * months(w[0], w[1]) + tb - ta))
            })
        })
    })
}

/// Non-recursive Appendix J `(b)(5)` unit-period measurement directly from `start` to `payment`.
fn unit_periods_from_start(start: Ymd, payment: Ymd, series: &[Ymd], periods_per_year: f64) -> (u32, f64) {
    if payment <= start {
        return (0, 0.0);
    }
    let days = start.days_between(payment).max(0);
    let split = |n: i64, unit: i64| ((n / unit) as u32, (n % unit) as f64 / unit as f64);
    let months_per_unit = 12.0 / periods_per_year;
    let whole_months = (months_per_unit - months_per_unit.round()).abs() < 1e-9
        && (1.0..=12.0).contains(&months_per_unit.round());
    if whole_months || (periods_per_year - 24.0).abs() < 1e-9 {
        // Measure whole months back from `payment` using series measuring day, then odd days left.
        let day = measuring_day(payment, series);
        let mut m = ((payment.year - start.year) * 12 + payment.month as i32 - start.month as i32).max(0);
        while m > 0 && step_back_months(payment, m, day) < start {
            m -= 1;
        }
        let left = if m == 0 {
            days
        } else {
            start.days_between(step_back_months(payment, m, day)).max(0)
        };
        if months_per_unit < 11.5 {
            return split(30 * m as i64 + left, (30.0 * months_per_unit).round() as i64);
        }
        // Annual unit period: leftover whole months count as months/12; otherwise odd days count as days/365.
        let years = m / 12;
        if left == 0 {
            return (years as u32, (m % 12) as f64 / 12.0);
        }
        let rest = if years == 0 {
            days
        } else {
            start.days_between(step_back_months(payment, years * 12, day)).max(0)
        };
        let (extra, f) = split(rest, 365);
        return (years as u32 + extra, f);
    }
    for (per_year, unit) in [(13.0, 28), (26.0, 14), (52.0, 7)] {
        if (periods_per_year - per_year).abs() < 1e-9 {
            return split(days, unit);
        }
    }
    let units = days as f64 * periods_per_year / 365.0;
    (units.floor() as u32, units.fract().clamp(0.0, 1.0 - 1e-12))
}

/// Compute Regulation Z Appendix J `(b)(5)` full unit periods `t` and fractional unit period `f in [0, 1)`
/// from consummation `start` to `payment` across the full payment `series`.
fn unit_periods_appendix_j(start: Ymd, payment: Ymd, series: &[Ymd], periods_per_year: f64) -> (u32, f64) {
    if payment <= start {
        return (0, 0.0);
    }
    // Appendix J (c)(1): for regular twice-a-month payments, measure the first payment from `start`
    // using its even-parity measuring day, and place every payment k (including k=0) at (t0 + k, f0).
    // Requires series[0] >= start so pre-advance payments aren't shifted by clamping.
    if (periods_per_year - 24.0).abs() < 1e-9
        && series.len() >= 2
        && series[0] >= start
        && is_twice_a_month(series)
    {
        if let Some(k) = series.iter().position(|&d| d == payment) {
            let same_day: Vec<Ymd> = series.iter().copied().step_by(2).collect();
            let (t0, f0) = unit_periods_from_start(start, series[0], &same_day, periods_per_year);
            return (t0 + k as u32, f0);
        }
    }
    unit_periods_from_start(start, payment, series, periods_per_year)
}

/// Appendix J (b)(4)(ii) and (b)(5)(v) to (vii): one advance repaid by one payment. The unit-period is the term of
/// the loan, at most one year. Returns the full unit-periods, the fraction left over, and the unit-periods per year.
pub(crate) fn single_payment_unit_periods(start: Ymd, due: Ymd) -> (u32, f64, f64) {
    let back = |months: i32| step_back_months(due, months, due.day);
    let mut months = (due.year - start.year) * 12 + due.month as i32 - start.month as i32;
    // The same date of another month, or its last day when that month is too short (January 31 to February 28).
    let whole = months > 0 && (back(months) == start || start.add_months(months, Some(start.day)) == due);
    if !whole && back(months) < start {
        months -= 1;
    }
    if months < 12 {
        let per_year = if whole {
            12.0 / months as f64
        } else {
            365.0 / start.days_between(due) as f64
        };
        return (1, 0.0, per_year);
    }
    let years = months / 12;
    if whole {
        return (years as u32, (months % 12) as f64 / 12.0, 1.0);
    }
    let rest_days = start.days_between(back(years * 12)).max(0);
    (years as u32 + (rest_days / 365) as u32, (rest_days % 365) as f64 / 365.0, 1.0)
}

/// Solve periodic rate `r` (such that APR = periods_per_year * r * 100%) using Regulation Z
/// Appendix J General Equation with one or more dated advances:
/// `sum_j advance_j / ((1 + f_j * r) * (1 + r)^w_j) = sum_k payment_k / ((1 + f_k * r) * (1 + r)^t_k)`.
/// Fails closed if the true periodic rate exceeds the solver's bracket ceiling instead of clamping.
fn solve_multi_advance_apr_pct(
    dated_advances: &[(u32, f64, i64)],
    dated_payments: &[(u32, f64, i64)],
    periods_per_year: f64,
) -> Result<f64, String> {
    if !periods_per_year.is_finite() || periods_per_year <= 0.0 || periods_per_year > 366.0 {
        return Err("periodsPerYear must be finite and within (0, 366] for TILA APR".into());
    }
    let total_adv: f64 = dated_advances.iter().map(|&(_, _, a)| a as f64).sum();
    if total_adv <= 0.0 || dated_payments.is_empty() {
        return Ok(0.0);
    }
    let total_pmt: f64 = dated_payments.iter().map(|&(_, _, p)| p as f64).sum();
    if total_pmt <= total_adv {
        return Ok(0.0);
    }

    let pv_series = |series: &[(u32, f64, i64)], r: f64| -> f64 {
        let mut sum = 0.0;
        let factor = 1.0 + r;
        for &(t, f, amt) in series {
            if amt == 0 {
                continue;
            }
            let pow_t = factor.powi(t as i32);
            let denom = (1.0 + f * r) * pow_t;
            if !denom.is_finite() || denom <= 0.0 {
                continue;
            }
            sum += (amt as f64) / denom;
        }
        sum
    };
    let net_diff = |r: f64| -> f64 { pv_series(dated_payments, r) - pv_series(dated_advances, r) };

    // Bracket root in [0.0, hi] where net_diff(lo) >= 0 >= net_diff(hi)
    let mut lo = 0.0_f64;
    let mut hi = 0.5_f64;
    while net_diff(hi) > 0.0 && hi < 50.0 {
        hi *= 2.0;
    }
    if net_diff(hi) > 0.0 {
        return Err(format!(
            "TILA APR exceeds solver bracket ceiling (>{:.0}% APR); cannot compute without clamping",
            hi * periods_per_year * 100.0
        ));
    }
    for _ in 0..80 {
        let mid = 0.5 * (lo + hi);
        if net_diff(mid) > 0.0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let periodic_rate = 0.5 * (lo + hi);
    let apr_pct = periodic_rate * periods_per_year * 100.0;
    let rounded_pct = (apr_pct * 10_000.0).round() / 10_000.0;
    if !rounded_pct.is_finite() || rounded_pct < 0.0 {
        return Err("TILA APR calculation overflowed finite float bounds".into());
    }
    Ok(rounded_pct)
}

fn build_tila_disclosure_from_dated_payments(
    principal_cents: i64,
    prepaid_finance_charge_cents: i64,
    schedule: Vec<TilaPaymentRow>,
    dated_payments: &[(u32, f64, i64)],
    periods_per_year: f64,
) -> Result<TilaDisclosure, String> {
    if !(1..=MAX_MONETARY_CENTS).contains(&principal_cents) {
        return Err(format!(
            "Principal must be 1..{} for TILA disclosure",
            MAX_MONETARY_CENTS
        ));
    }
    if prepaid_finance_charge_cents < 0 || prepaid_finance_charge_cents >= principal_cents {
        return Err("Prepaid finance charge must be non-negative and less than principal".into());
    }
    let af = principal_cents - prepaid_finance_charge_cents;
    build_tila_disclosure_from_multi_advance(
        principal_cents,
        prepaid_finance_charge_cents,
        &[(0, 0.0, af)],
        schedule,
        dated_payments,
        periods_per_year,
    )
}

fn build_tila_disclosure_from_multi_advance(
    total_principal_cents: i64,
    prepaid_finance_charge_cents: i64,
    dated_advances: &[(u32, f64, i64)],
    schedule: Vec<TilaPaymentRow>,
    dated_payments: &[(u32, f64, i64)],
    periods_per_year: f64,
) -> Result<TilaDisclosure, String> {
    if !(1..=MAX_MONETARY_CENTS).contains(&total_principal_cents) {
        return Err(format!(
            "Principal must be 1..{} for TILA disclosure",
            MAX_MONETARY_CENTS
        ));
    }
    if prepaid_finance_charge_cents < 0 || prepaid_finance_charge_cents >= total_principal_cents {
        return Err("Prepaid finance charge must be non-negative and less than principal".into());
    }
    if schedule.is_empty() {
        return Err("Schedule cannot be empty for TILA disclosure".into());
    }

    let amount_financed_cents = total_principal_cents - prepaid_finance_charge_cents;
    let mut total_of_payments_cents = 0i64;
    for r in &schedule {
        if r.payment_amount_cents < 0 {
            return Err("TILA schedule payment amounts must be non-negative".into());
        }
        total_of_payments_cents =
            checked_add_i64(total_of_payments_cents, r.payment_amount_cents, "totalOfPaymentsCents")?;
    }
    let finance_charge_cents =
        checked_sub_i64(total_of_payments_cents, amount_financed_cents, "financeChargeCents")?.max(0);
    let apr_pct = solve_multi_advance_apr_pct(dated_advances, dated_payments, periods_per_year)?;
    let apr_bps_f = (apr_pct * 100.0).round();
    if !apr_bps_f.is_finite() || apr_bps_f < 0.0 || apr_bps_f > 9_007_199_254_740_991.0 {
        return Err("TILA APR basis points exceeded safe integer bounds".into());
    }
    let apr_bps = apr_bps_f as i64;

    let mut doc = String::new();
    doc.push_str("TRUTH IN LENDING DISCLOSURE STATEMENT\n");
    doc.push_str("=====================================\n\n");
    doc.push_str(&format!("ANNUAL PERCENTAGE RATE (APR): {:.2}%\n", apr_pct));
    doc.push_str(&format!("Finance Charge:               {}\n", fmt_usd(finance_charge_cents)));
    doc.push_str(&format!("Amount Financed:              {}\n", fmt_usd(amount_financed_cents)));
    doc.push_str(&format!("Total of Payments:            {}\n\n", fmt_usd(total_of_payments_cents)));
    doc.push_str("PAYMENT SCHEDULE:\n");
    doc.push_str("No. | Due Date   | Payment     | Principal   | Interest   | Fees     | Balance\n");
    doc.push_str("----|------------|-------------|-------------|------------|----------|------------\n");
    for row in &schedule {
        doc.push_str(&format!(
            "{:>3} | {:<10} | {:>11} | {:>11} | {:>10} | {:>8} | {:>11}\n",
            row.payment_number,
            row.payment_date,
            fmt_usd(row.payment_amount_cents),
            fmt_usd(row.principal_cents),
            fmt_usd(row.interest_cents),
            fmt_usd(row.fees_cents),
            fmt_usd(row.balance_cents)
        ));
    }

    Ok(TilaDisclosure {
        annual_percentage_rate_pct: apr_pct,
        annual_percentage_rate_bps: apr_bps,
        finance_charge_cents,
        amount_financed_cents,
        total_of_payments_cents,
        prepaid_finance_charge_cents,
        payment_count: schedule.len(),
        payment_schedule: schedule,
        formatted_document: doc,
    })
}

fn fmt_usd(cents: i64) -> String {
    let neg = cents < 0;
    let abs = cents.unsigned_abs();
    let d = abs / 100;
    let c = abs % 100;
    let ds = d.to_string();
    let mut rev = String::new();
    for (i, ch) in ds.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            rev.push(',');
        }
        rev.push(ch);
    }
    let formatted: String = rev.chars().rev().collect();
    format!("{}${}.{:02}", if neg { "-" } else { "" }, formatted, c)
}

pub fn generate_tila_disclosure(
    principal_cents: i64,
    prepaid_finance_charge_cents: i64,
    schedule: Vec<TilaPaymentRow>,
) -> Result<TilaDisclosure, String> {
    generate_tila_disclosure_with_frequency(principal_cents, prepaid_finance_charge_cents, schedule, 12.0)
}

/// Generate a TILA / Regulation Z disclosure assuming equal unit periods of length `1 / periods_per_year`.
/// When exact consummation and payment dates are available (including odd first periods or shifted due dates),
/// prefer `generate_tila_disclosure_dated`.
pub fn generate_tila_disclosure_with_frequency(
    principal_cents: i64,
    prepaid_finance_charge_cents: i64,
    schedule: Vec<TilaPaymentRow>,
    periods_per_year: f64,
) -> Result<TilaDisclosure, String> {
    let dated: Vec<(u32, f64, i64)> = schedule
        .iter()
        .enumerate()
        .map(|(idx, r)| ((idx + 1) as u32, 0.0, r.payment_amount_cents))
        .collect();
    build_tila_disclosure_from_dated_payments(
        principal_cents,
        prepaid_finance_charge_cents,
        schedule,
        &dated,
        periods_per_year,
    )
}

/// Generate a TILA / Regulation Z Appendix J `(b)(8)` disclosure for loans with planned future advances
/// disclosed at consummation (`sum_j A_j / ((1+f_j*i)(1+i)^w_j) = sum_k P_k / ((1+f_k*i)(1+i)^t_k)`).
pub fn generate_tila_disclosure_dated_multi_advance(
    start_date: Ymd,
    initial_principal_cents: i64,
    prepaid_finance_charge_cents: i64,
    planned_advances: &[(Ymd, i64)],
    schedule: Vec<TilaPaymentRow>,
    periods_per_year: f64,
) -> Result<TilaDisclosure, String> {
    if !(1..=MAX_MONETARY_CENTS).contains(&initial_principal_cents) {
        return Err(format!(
            "Principal must be 1..{} for TILA disclosure",
            MAX_MONETARY_CENTS
        ));
    }
    if prepaid_finance_charge_cents < 0 || prepaid_finance_charge_cents >= initial_principal_cents {
        return Err("Prepaid finance charge must be non-negative and less than principal".into());
    }
    if planned_advances.is_empty() {
        return generate_tila_disclosure_dated(
            start_date,
            initial_principal_cents,
            prepaid_finance_charge_cents,
            schedule,
            periods_per_year,
        );
    }
    let dates = schedule
        .iter()
        .map(|r| Ymd::parse(&r.payment_date).ok_or_else(|| format!("Invalid TILA paymentDate: {}", r.payment_date)))
        .collect::<Result<Vec<_>, String>>()?;
    let dated_payments: Vec<(u32, f64, i64)> = schedule
        .iter()
        .zip(&dates)
        .map(|(r, &d)| {
            let (t, f) = unit_periods_appendix_j(start_date, d, &dates, periods_per_year);
            (t, f, r.payment_amount_cents)
        })
        .collect();
    let mut total_principal = initial_principal_cents;
    let mut dated_advances: Vec<(u32, f64, i64)> =
        vec![(0, 0.0, initial_principal_cents - prepaid_finance_charge_cents)];
    for &(adv_date, amt) in planned_advances {
        if adv_date < start_date {
            return Err(format!(
                "Planned advance date {} precedes loan startDate {}",
                adv_date, start_date
            ));
        }
        if !(1..=MAX_MONETARY_CENTS).contains(&amt) {
            return Err(format!("Planned advance amount must be 1..{}", MAX_MONETARY_CENTS));
        }
        total_principal = checked_add_i64(total_principal, amt, "totalPlannedPrincipalCents")?;
        if total_principal > MAX_MONETARY_CENTS {
            return Err(format!("Total planned principal exceeds {}", MAX_MONETARY_CENTS));
        }
        let (w, f) = unit_periods_appendix_j(start_date, adv_date, &dates, periods_per_year);
        dated_advances.push((w, f, amt));
    }
    build_tila_disclosure_from_multi_advance(
        total_principal,
        prepaid_finance_charge_cents,
        &dated_advances,
        schedule,
        &dated_payments,
        periods_per_year,
    )
}

/// Generate a TILA / Regulation Z Appendix J disclosure honoring exact payment dates from `start_date`.
/// Properly accounts for odd first periods, shifted due dates, and skipped periods using the
/// Appendix J General Equation `AmountFinanced = sum_k payment_k / ((1 + f_k * i) * (1 + i)^t_k)`.
pub fn generate_tila_disclosure_dated(
    start_date: Ymd,
    principal_cents: i64,
    prepaid_finance_charge_cents: i64,
    schedule: Vec<TilaPaymentRow>,
    periods_per_year: f64,
) -> Result<TilaDisclosure, String> {
    if !periods_per_year.is_finite() || periods_per_year <= 0.0 || periods_per_year > 366.0 {
        return Err("periodsPerYear must be finite and within (0, 366] for TILA APR".into());
    }
    let dates = schedule
        .iter()
        .map(|r| Ymd::parse(&r.payment_date).ok_or_else(|| format!("Invalid TILA paymentDate: {}", r.payment_date)))
        .collect::<Result<Vec<_>, String>>()?;
    let mut paid = schedule.iter().zip(&dates).filter(|(r, _)| r.payment_amount_cents > 0);
    let single = match (paid.next(), paid.next()) {
        (Some((_, &due)), None) if due > start_date => Some(single_payment_unit_periods(start_date, due)),
        _ => None,
    };
    let dated: Vec<(u32, f64, i64)> = schedule
        .iter()
        .zip(&dates)
        .map(|(r, &d)| {
            let (t, f) = match single {
                Some((t, f, _)) => (t, f),
                None => unit_periods_appendix_j(start_date, d, &dates, periods_per_year),
            };
            (t, f, r.payment_amount_cents)
        })
        .collect();
    build_tila_disclosure_from_dated_payments(
        principal_cents,
        prepaid_finance_charge_cents,
        schedule,
        &dated,
        single.map_or(periods_per_year, |(_, _, per_year)| per_year),
    )
}
