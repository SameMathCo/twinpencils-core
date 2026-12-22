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

#[derive(Clone, Debug, Serialize, Deserialize)]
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

fn step_back_months(due: Ymd, months: i32, due_is_eom: bool) -> Option<Ymd> {
    let total = due.year.checked_mul(12)?.checked_add(due.month as i32 - 1)?.checked_sub(months)?;
    let ty = total.div_euclid(12);
    let tm = (total.rem_euclid(12) + 1) as u8;
    let max_d = days_in_month(ty, tm);
    let td = if due_is_eom { max_d } else { due.day.min(max_d) };
    Ymd::new(ty, tm, td)
}

/// Compute Regulation Z Appendix J `(b)(5)` full unit periods `t` and fractional unit period `f in [0, 1)`
/// from consummation `start` to `payment_date`.
fn unit_periods_appendix_j(start: Ymd, payment_date: Ymd, periods_per_year: f64) -> (u32, f64) {
    if payment_date <= start {
        return (0, 0.0);
    }
    if (periods_per_year - 12.0).abs() < 1e-9 {
        let due_is_eom = payment_date.day == days_in_month(payment_date.year, payment_date.month);
        let start_is_eom = start.day == days_in_month(start.year, start.month);
        let preserve_eom = due_is_eom && start_is_eom && start.day >= payment_date.day;
        let mut m = (payment_date.year - start.year) * 12 + (payment_date.month as i32 - start.month as i32);
        if m < 0 {
            m = 0;
        }
        while m > 0 {
            if let Some(cand) = step_back_months(payment_date, m, preserve_eom) {
                if cand >= start {
                    break;
                }
            }
            m -= 1;
        }
        let anchor = step_back_months(payment_date, m, preserve_eom).unwrap_or(payment_date);
        let odd_days = start.days_between(anchor).max(0);
        let extra_m = (odd_days / 30) as i32;
        let rem_days = odd_days % 30;
        let t = (m + extra_m).max(0) as u32;
        let f = (rem_days as f64) / 30.0;
        return (t, f);
    }

    let days = start.days_between(payment_date).max(0);
    if (periods_per_year - 24.0).abs() < 1e-9 {
        // Appendix J (b)(5): semi-monthly unit period is 1/2 calendar month (15-day odd fraction)
        let due_is_eom = payment_date.day == days_in_month(payment_date.year, payment_date.month);
        let start_is_eom = start.day == days_in_month(start.year, start.month);
        let preserve_eom = due_is_eom && start_is_eom && start.day >= payment_date.day;
        let mut m = (payment_date.year - start.year) * 12 + (payment_date.month as i32 - start.month as i32);
        if m < 0 {
            m = 0;
        }
        while m > 0 {
            if let Some(cand) = step_back_months(payment_date, m, preserve_eom) {
                if cand >= start {
                    break;
                }
            }
            m -= 1;
        }
        let anchor = step_back_months(payment_date, m, preserve_eom).unwrap_or(payment_date);
        let odd_days = start.days_between(anchor).max(0);
        let half_months = (m * 2) + (odd_days / 15) as i32;
        let rem_days = odd_days % 15;
        return (half_months.max(0) as u32, (rem_days as f64) / 15.0);
    }
    if (periods_per_year - 4.0).abs() < 1e-9
        || (periods_per_year - 2.0).abs() < 1e-9
        || (periods_per_year - 1.0).abs() < 1e-9
    {
        // Multi-month unit periods (quarterly=3m, semi-annual=6m, annual=12m) per Appendix J (b)(5)(iv)
        let step_m: i32 = if (periods_per_year - 4.0).abs() < 1e-9 {
            3
        } else if (periods_per_year - 2.0).abs() < 1e-9 {
            6
        } else {
            12
        };
        let unit_denom = if step_m == 12 { 365.0 } else { (step_m as f64) * 30.0 };
        let due_is_eom = payment_date.day == days_in_month(payment_date.year, payment_date.month);
        let start_is_eom = start.day == days_in_month(start.year, start.month);
        let preserve_eom = due_is_eom && start_is_eom && start.day >= payment_date.day;
        let total_m = (payment_date.year - start.year) * 12 + (payment_date.month as i32 - start.month as i32);
        let mut q = (total_m / step_m).max(0);
        while q > 0 {
            if let Some(cand) = step_back_months(payment_date, q * step_m, preserve_eom) {
                if cand >= start {
                    break;
                }
            }
            q -= 1;
        }
        let anchor = step_back_months(payment_date, q * step_m, preserve_eom).unwrap_or(payment_date);
        let odd_days = start.days_between(anchor).max(0);
        let f = (odd_days as f64) / unit_denom;
        let extra = f.floor() as i32;
        return ((q + extra).max(0) as u32, (f - (extra as f64)).clamp(0.0, 1.0 - 1e-12));
    }
    if (periods_per_year - 13.0).abs() < 1e-9 {
        return ((days / 28) as u32, ((days % 28) as f64) / 28.0);
    }
    if (periods_per_year - 26.0).abs() < 1e-9 {
        return ((days / 14) as u32, ((days % 14) as f64) / 14.0);
    }
    if (periods_per_year - 52.0).abs() < 1e-9 {
        return ((days / 7) as u32, ((days % 7) as f64) / 7.0);
    }
    let unit_days = 365.0 / periods_per_year;
    let units = (days as f64) / unit_days;
    let t = units.floor().max(0.0) as u32;
    let f = (units - (t as f64)).clamp(0.0, 1.0 - 1e-12);
    (t, f)
}

/// Solve periodic rate `r` (such that APR = periods_per_year * r * 100%) using Regulation Z
/// Appendix J General Equation:
/// `amount_financed = sum_k payment_k / ((1 + f_k * r) * (1 + r)^t_k)`.
/// Fails closed if the true periodic rate exceeds the solver's bracket ceiling instead of clamping.
fn solve_dated_apr_pct(
    amount_financed_cents: i64,
    dated_payments: &[(u32, f64, i64)],
    periods_per_year: f64,
) -> Result<f64, String> {
    if !periods_per_year.is_finite() || periods_per_year <= 0.0 || periods_per_year > 366.0 {
        return Err("periodsPerYear must be finite and within (0, 366] for TILA APR".into());
    }
    if amount_financed_cents <= 0 || dated_payments.is_empty() {
        return Ok(0.0);
    }
    let af = amount_financed_cents as f64;
    let total: f64 = dated_payments.iter().map(|&(_, _, p)| p as f64).sum();
    if total <= af {
        return Ok(0.0);
    }

    let pv = |r: f64| -> f64 {
        let mut sum = 0.0;
        let factor = 1.0 + r;
        for &(t, f, p) in dated_payments {
            if p == 0 {
                continue;
            }
            let pow_t = factor.powi(t as i32);
            let denom = (1.0 + f * r) * pow_t;
            if !denom.is_finite() || denom <= 0.0 {
                continue;
            }
            sum += (p as f64) / denom;
        }
        sum
    };

    // Bracket root in [0.0, hi] where pv(lo) >= af >= pv(hi)
    let mut lo = 0.0_f64;
    let mut hi = 0.5_f64;
    while pv(hi) > af && hi < 50.0 {
        hi *= 2.0;
    }
    if pv(hi) > af {
        return Err(format!(
            "TILA APR exceeds solver bracket ceiling (>{:.0}% APR); cannot compute without clamping",
            hi * periods_per_year * 100.0
        ));
    }
    for _ in 0..80 {
        let mid = 0.5 * (lo + hi);
        if pv(mid) > af {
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
    if schedule.is_empty() {
        return Err("Schedule cannot be empty for TILA disclosure".into());
    }

    let amount_financed_cents = principal_cents - prepaid_finance_charge_cents;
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
    let apr_pct = solve_dated_apr_pct(amount_financed_cents, dated_payments, periods_per_year)?;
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
    let mut dated: Vec<(u32, f64, i64)> = Vec::with_capacity(schedule.len());
    for row in &schedule {
        let pay_date = Ymd::parse(&row.payment_date)
            .ok_or_else(|| format!("Invalid TILA paymentDate: {}", row.payment_date))?;
        let (t, f) = unit_periods_appendix_j(start_date, pay_date, periods_per_year);
        dated.push((t, f, row.payment_amount_cents));
    }
    build_tila_disclosure_from_dated_payments(
        principal_cents,
        prepaid_finance_charge_cents,
        schedule,
        &dated,
        periods_per_year,
    )
}
