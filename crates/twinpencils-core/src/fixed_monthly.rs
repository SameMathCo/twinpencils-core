//! Exact `fixed-monthly.v1` deterministic installment schedule calculator.
//! Uses exact integer rational arithmetic (`i128` + `BigUint`) with half-even cent rounding.

use crate::bigint::{half_even_big, BigUint};
use crate::date::Ymd;
use crate::rounding::{round_rational, RoundingMode};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const FIXED_MONTHLY_VERSION: &str = "fixed-monthly.v1";
const MONTHLY_DIVISOR: u64 = 120_000;

pub fn monthly_interest_cents(opening_cents: i64, annual_rate_bps: i64) -> i64 {
    if opening_cents <= 0 || annual_rate_bps <= 0 {
        return 0;
    }
    crate::i128_to_i64_checked(
        round_rational(
            (opening_cents as i128) * (annual_rate_bps as i128),
            MONTHLY_DIVISOR as i128,
            RoundingMode::RoundHalfEven,
        ),
        "monthlyInterestCents",
    )
    .expect("monthly_interest_cents arithmetic overflow")
}

/// Checked, bounded exact level monthly payment calculator (BigUint half-even).
pub fn try_level_payment_cents(
    principal_cents: i64,
    annual_rate_bps: i64,
    term_months: u32,
) -> Result<i64, String> {
    if !(0..=crate::MAX_MONETARY_CENTS).contains(&principal_cents) {
        return Err(format!(
            "principalCents must be 0..={}",
            crate::MAX_MONETARY_CENTS
        ));
    }
    if !(0..=100_000).contains(&annual_rate_bps) {
        return Err("annualRateBps must be 0..=100000".into());
    }
    if term_months == 0 || term_months > 360 {
        return Err("termMonths must be 1..=360".into());
    }
    if principal_cents == 0 {
        return Ok(0);
    }
    let p = BigUint::from_u64(principal_cents as u64);
    let b = BigUint::from_u64(annual_rate_bps as u64);
    let n = BigUint::from_u64(term_months as u64);
    if b.is_zero() {
        return half_even_big(&p, &n)
            .to_i64()
            .ok_or_else(|| "regularPaymentCents overflowed i64".to_string());
    }
    let div = BigUint::from_u64(MONTHLY_DIVISOR);
    let growth = div.add(&b).pow(term_months);
    let base_pow = div.pow(term_months);
    let numerator = p.mul(&b).mul(&growth);
    let denominator = div.mul(&growth.sub(&base_pow));
    half_even_big(&numerator, &denominator)
        .to_i64()
        .ok_or_else(|| "regularPaymentCents overflowed i64".to_string())
}

pub fn level_payment_cents(principal_cents: i64, annual_rate_bps: i64, term_months: u32) -> i64 {
    try_level_payment_cents(principal_cents, annual_rate_bps, term_months)
        .expect("level_payment_cents invalid or overflowing inputs")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FixedMonthlyPeriod {
    pub period: u32,
    pub due_date: String,
    pub opening_cents: i64,
    pub interest_cents: i64,
    pub principal_cents: i64,
    pub payment_cents: i64,
    pub closing_cents: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FixedMonthlySchedule {
    pub version: String,
    pub ok: bool,
    pub currency: String,
    pub regular_payment_cents: i64,
    pub total_interest_cents: i64,
    pub total_payment_cents: i64,
    pub schedule: Vec<FixedMonthlyPeriod>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixedMonthlyErrorDetail {
    pub code: String,
    pub field: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixedMonthlyError {
    pub version: String,
    pub ok: bool,
    pub error: FixedMonthlyErrorDetail,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FixedMonthlyOutcome {
    Ok(FixedMonthlySchedule),
    Err(FixedMonthlyError),
}

fn fail(code: &str, field: &str) -> FixedMonthlyOutcome {
    FixedMonthlyOutcome::Err(FixedMonthlyError {
        version: FIXED_MONTHLY_VERSION.into(),
        ok: false,
        error: FixedMonthlyErrorDetail {
            code: code.into(),
            field: field.into(),
        },
    })
}

fn json_safe_int(val: &Value) -> Option<i64> {
    if let Some(i) = val.as_i64() {
        if (-9_007_199_254_740_991..=9_007_199_254_740_991).contains(&i) {
            return Some(i);
        }
    }
    if let Some(f) = val.as_f64() {
        if f.is_finite() && f.fract() == 0.0 && f.abs() <= 9_007_199_254_740_991.0 {
            return Some(f as i64);
        }
    }
    None
}

/// Exact `fixed-monthly.v1` validation & schedule generation (preserving exact v1 validation order).
pub fn calculate_fixed_monthly_value(input: &Value) -> FixedMonthlyOutcome {
    let Some(map) = input.as_object() else {
        return fail("INVALID_OBJECT", "$");
    };
    let Some(ver) = map.get("version") else {
        return fail("REQUIRED", "version");
    };
    if ver.as_str() != Some(FIXED_MONTHLY_VERSION) {
        return fail("UNSUPPORTED_VERSION", "version");
    }
    const ALLOWED: [&str; 8] = [
        "version",
        "currency",
        "dayCount",
        "rounding",
        "startDate",
        "principalCents",
        "annualRateBps",
        "termMonths",
    ];
    if map.keys().any(|k| !ALLOWED.contains(&k.as_str())) {
        return fail("UNKNOWN_FIELD", "$");
    }
    for (k, expected) in [
        ("currency", "USD"),
        ("dayCount", "30E/360"),
        ("rounding", "HALF_EVEN"),
    ] {
        let Some(v) = map.get(k) else {
            return fail("REQUIRED", k);
        };
        if v.as_str() != Some(expected) {
            return fail("UNSUPPORTED_VALUE", k);
        }
    }
    let Some(sd_val) = map.get("startDate") else {
        return fail("REQUIRED", "startDate");
    };
    let Some(sd_str) = sd_val.as_str() else {
        return fail("INVALID_DATE", "startDate");
    };
    let Some(start) = Ymd::parse(sd_str) else {
        return fail("INVALID_DATE", "startDate");
    };
    if start.year < 2000 || start.year > 2099 || start.day != 1 {
        return fail("UNSUPPORTED_VALUE", "startDate");
    }

    let mut ints = [0i64; 3];
    for (idx, (k, min, max)) in [
        ("principalCents", 10_000i64, 100_000_000i64),
        ("annualRateBps", 0i64, 3_000i64),
        ("termMonths", 1i64, 12i64),
    ]
    .iter()
    .enumerate()
    {
        let Some(v) = map.get(*k) else {
            return fail("REQUIRED", k);
        };
        let Some(n) = json_safe_int(v) else {
            return fail("INVALID_INTEGER", k);
        };
        if n < *min || n > *max {
            return fail("OUT_OF_RANGE", k);
        }
        ints[idx] = n;
    }

    FixedMonthlyOutcome::Ok(build_fixed_monthly_schedule(start, ints[0], ints[1], ints[2] as u32))
}

pub(crate) fn try_build_fixed_monthly_schedule_with_max_rate(
    start: Ymd,
    principal_cents: i64,
    annual_rate_bps: i64,
    term_months: u32,
    max_rate_bps: i64,
) -> Result<FixedMonthlySchedule, String> {
    if term_months == 0 || term_months > 360 {
        return Err("termMonths must be 1..360".into());
    }
    if !(1..=crate::MAX_MONETARY_CENTS).contains(&principal_cents) || !(0..=max_rate_bps).contains(&annual_rate_bps) {
        return Err(format!(
            "principalCents must be 1..={} and annualRateBps 0..{}",
            crate::MAX_MONETARY_CENTS, max_rate_bps
        ));
    }
    let regular_payment_cents = try_level_payment_cents(principal_cents, annual_rate_bps, term_months)?;
    let mut schedule = Vec::with_capacity(term_months as usize);
    let mut balance = principal_cents;
    let mut total_interest_cents = 0i64;

    for period in 1..=term_months {
        let interest_cents = crate::i128_to_i64_checked(
            round_rational(
                (balance as i128) * (annual_rate_bps as i128),
                MONTHLY_DIVISOR as i128,
                RoundingMode::RoundHalfEven,
            ),
            "interestCents",
        )?;
        let principal = if period == term_months {
            balance
        } else {
            (regular_payment_cents - interest_cents).max(0).min(balance)
        };
        let payment_cents = crate::checked_add_i64(principal, interest_cents, "paymentCents")?;
        let due = start
            .try_add_months(period as i32, Some(start.day))
            .filter(|d| (0..=9999).contains(&d.year))
            .ok_or_else(|| format!("Schedule due date for period {} exceeds supported 4-digit ISO year range (0000..=9999)", period))?;
        schedule.push(FixedMonthlyPeriod {
            period,
            due_date: due.to_iso(),
            opening_cents: balance,
            interest_cents,
            principal_cents: principal,
            payment_cents,
            closing_cents: balance - principal,
        });
        total_interest_cents = crate::checked_add_i64(total_interest_cents, interest_cents, "totalInterestCents")?;
        balance -= principal;
    }

    let total_payment_cents =
        crate::checked_add_i64(principal_cents, total_interest_cents, "totalPaymentCents")?;
    Ok(FixedMonthlySchedule {
        version: FIXED_MONTHLY_VERSION.into(),
        ok: true,
        currency: "USD".into(),
        regular_payment_cents,
        total_interest_cents,
        total_payment_cents,
        schedule,
    })
}

/// Core fixed-monthly schedule builder (also usable for general loans up to 360 months in Core Calculator).
/// Panics instead of silently wrapping on invalid or overflowing inputs; prefer `try_build_fixed_monthly_schedule`.
pub fn build_fixed_monthly_schedule(
    start: Ymd,
    principal_cents: i64,
    annual_rate_bps: i64,
    term_months: u32,
) -> FixedMonthlySchedule {
    try_build_fixed_monthly_schedule_with_max_rate(start, principal_cents, annual_rate_bps, term_months, 100_000)
        .expect("build_fixed_monthly_schedule invalid or overflowing inputs")
}

/// Checked, bounded fixed-monthly schedule builder failing closed on out-of-range inputs or i64 overflow.
pub fn try_build_fixed_monthly_schedule(
    start: Ymd,
    principal_cents: i64,
    annual_rate_bps: i64,
    term_months: u32,
) -> Result<FixedMonthlySchedule, String> {
    try_build_fixed_monthly_schedule_with_max_rate(start, principal_cents, annual_rate_bps, term_months, 10_000)
}
