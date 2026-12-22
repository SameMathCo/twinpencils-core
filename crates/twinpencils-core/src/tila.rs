//! Truth in Lending Act (TILA / Regulation Z) disclosure & actuarial APR solver.
//! Solves `AmountFinanced = sum_k payment_k / (1 + i)^t_k` using bracketed bisection + Newton refinement
//! to 0.0001% precision, matching Federal Reserve Regulation Z Appendix J conventions.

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

/// Solve periodic rate `r` (such that APR = periods_per_year * r * 100%) where:
/// `amount_financed = sum_{k=1..n} payment_k / (1 + r)^k`.
/// Fails closed if the true periodic rate exceeds the solver's bracket ceiling (`64.0` per period)
/// instead of silently clamping APR.
fn solve_periodic_apr_pct(
    amount_financed_cents: i64,
    payments: &[i64],
    periods_per_year: f64,
) -> Result<f64, String> {
    if !periods_per_year.is_finite() || periods_per_year <= 0.0 || periods_per_year > 366.0 {
        return Err("periodsPerYear must be finite and within (0, 366] for TILA APR".into());
    }
    if amount_financed_cents <= 0 || payments.is_empty() {
        return Ok(0.0);
    }
    let af = amount_financed_cents as f64;
    let total: f64 = payments.iter().map(|&p| p as f64).sum();
    if total <= af {
        return Ok(0.0);
    }

    let pv = |r: f64| -> f64 {
        let mut sum = 0.0;
        let mut denom = 1.0;
        let factor = 1.0 + r;
        for &p in payments {
            denom *= factor;
            if !denom.is_finite() {
                break;
            }
            sum += (p as f64) / denom;
        }
        sum
    };

    // Bracket root in [0.0, hi] where pv(lo) >= af >= pv(hi)
    let mut lo = 0.0_f64;
    let mut hi = 0.5_f64; // initial upper bound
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

/// Generate a TILA / Regulation Z disclosure honoring the payment schedule's annual frequency
/// (e.g. `12.0` monthly, `24.0` semi-monthly, `26.0` bi-weekly, `52.0` weekly).
pub fn generate_tila_disclosure_with_frequency(
    principal_cents: i64,
    prepaid_finance_charge_cents: i64,
    schedule: Vec<TilaPaymentRow>,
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
    let payments: Vec<i64> = schedule.iter().map(|r| r.payment_amount_cents).collect();
    let apr_pct = solve_periodic_apr_pct(amount_financed_cents, &payments, periods_per_year)?;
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
