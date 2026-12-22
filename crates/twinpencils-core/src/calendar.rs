//! Canonical day-count calendars (ACTUAL/ACTUAL ISDA cross-year, ACTUAL/360, ACTUAL/365,
//! 30E/360, 30U/360 with ISDA Feb EOM, 30/ACTUAL additive) and exact rational interest accrual.

use crate::date::{days_in_year, is_leap_year, Ymd};
use crate::rounding::{round_rational, RoundingMode};
use crate::{checked_add_i64, i128_to_i64_checked, MAX_MONETARY_CENTS};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DayCountConvention {
    ActualActual,
    #[serde(rename = "ACTUAL_360")]
    Actual360,
    #[serde(rename = "ACTUAL_365")]
    Actual365,
    #[serde(rename = "THIRTY_360")]
    Thirty360,     // 30E/360 (Eurobond)
    #[serde(rename = "THIRTY_360_US")]
    Thirty360Us,   // 30U/360 (US / ISDA with Feb EOM)
    ThirtyActual,  // 30E/360 numerator / Actual year denominator
}

impl DayCountConvention {
    pub const ALL: [DayCountConvention; 6] = [
        Self::ActualActual,
        Self::Actual360,
        Self::Actual365,
        Self::Thirty360,
        Self::Thirty360Us,
        Self::ThirtyActual,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::ActualActual => "ACTUAL/ACTUAL (ISDA)",
            Self::Actual360 => "ACTUAL/360 (Money Market)",
            Self::Actual365 => "ACTUAL/365 (Fixed)",
            Self::Thirty360 => "30E/360 (Eurobond)",
            Self::Thirty360Us => "30U/360 (US / NASD + Feb EOM)",
            Self::ThirtyActual => "30/ACTUAL (30E numerator / Actual year)",
        }
    }
}

/// 30E/360 Eurobond day count.
pub fn days_30e_360(start: Ymd, end: Ymd) -> i64 {
    let d1 = start.day.min(30) as i64;
    let d2 = end.day.min(30) as i64;
    (end.year as i64 - start.year as i64) * 360
        + (end.month as i64 - start.month as i64) * 30
        + (d2 - d1)
}

/// 30U/360 US / ISDA day count including the end-of-February rule.
pub fn days_30u_360(start: Ymd, end: Ymd) -> i64 {
    let mut d1 = start.day as i64;
    let mut d2 = end.day as i64;
    let start_eom_feb = start.is_end_of_february();
    let end_eom_feb = end.is_end_of_february();

    if start_eom_feb && end_eom_feb {
        d2 = 30;
    }
    if start_eom_feb || d1 == 31 {
        d1 = 30;
    }
    if d2 == 31 && d1 >= 30 {
        d2 = 30;
    }

    (end.year as i64 - start.year as i64) * 360
        + (end.month as i64 - start.month as i64) * 30
        + (d2 - d1)
}

pub fn days_between_convention(start: Ymd, end: Ymd, conv: DayCountConvention) -> i64 {
    if start == end {
        return 0;
    }
    match conv {
        DayCountConvention::ActualActual
        | DayCountConvention::Actual360
        | DayCountConvention::Actual365 => start.days_between(end),
        DayCountConvention::Thirty360 | DayCountConvention::ThirtyActual => days_30e_360(start, end),
        DayCountConvention::Thirty360Us => days_30u_360(start, end),
    }
}

/// Exact year-fraction as `(numerator, denominator)` with `denominator > 0`.
/// Handles cross-year ISDA splits cleanly for ACTUAL/ACTUAL (`d_leap/366 + d_common/365`).
pub fn year_fraction(start: Ymd, end: Ymd, conv: DayCountConvention) -> (i128, i128) {
    if start == end {
        return (0, 1);
    }
    let sign: i128 = if end < start { -1 } else { 1 };
    let (a, b) = if end < start { (end, start) } else { (start, end) };

    match conv {
        DayCountConvention::Actual360 => (sign * (a.days_between(b) as i128), 360),
        DayCountConvention::Actual365 => (sign * (a.days_between(b) as i128), 365),
        DayCountConvention::Thirty360 => (sign * (days_30e_360(a, b) as i128), 360),
        DayCountConvention::Thirty360Us => (sign * (days_30u_360(a, b) as i128), 360),
        DayCountConvention::ThirtyActual => {
            if a.year == b.year {
                return (sign * (days_30e_360(a, b) as i128), days_in_year(a.year) as i128);
            }
            // Cross-year split: 30E/360 numerator split at Jan 1 across leap/common denominators
            let mut leap_days: i128 = 0;
            let mut common_days: i128 = 0;
            let mut cursor = a;
            while cursor < b {
                let next_jan1 = Ymd::new(cursor.year + 1, 1, 1).unwrap();
                let seg_end = if next_jan1 < b { next_jan1 } else { b };
                let seg_days = days_30e_360(cursor, seg_end) as i128;
                if is_leap_year(cursor.year) {
                    leap_days += seg_days;
                } else {
                    common_days += seg_days;
                }
                cursor = seg_end;
            }
            (sign * (leap_days * 365 + common_days * 366), 366 * 365)
        }
        DayCountConvention::ActualActual => {
            if a.year == b.year {
                return (sign * (a.days_between(b) as i128), days_in_year(a.year) as i128);
            }
            // Cross-year ISDA: sum days_in_leap / 366 + days_in_nonleap / 365
            let mut leap_days: i128 = 0;
            let mut common_days: i128 = 0;
            let mut cursor = a;
            while cursor < b {
                let next_jan1 = Ymd::new(cursor.year + 1, 1, 1).unwrap();
                let seg_end = if next_jan1 < b { next_jan1 } else { b };
                let seg_days = cursor.days_between(seg_end) as i128;
                if is_leap_year(cursor.year) {
                    leap_days += seg_days;
                } else {
                    common_days += seg_days;
                }
                cursor = seg_end;
            }
            // Exact combined fraction: (leap_days * 365 + common_days * 366) / (366 * 365)
            let num = leap_days * 365 + common_days * 366;
            let den = 366 * 365;
            (sign * num, den)
        }
    }
}

/// Checked exact interest in cents for `(principal_cents, annual_rate_bps)` over `[start, end)`.
/// Returns `Err` if intermediate rational arithmetic or the rounded `i64` result would overflow.
pub fn try_interest_cents_for_interval(
    principal_cents: i64,
    annual_rate_bps: i64,
    start: Ymd,
    end: Ymd,
    conv: DayCountConvention,
    mode: RoundingMode,
) -> Result<i64, String> {
    if principal_cents == 0 || annual_rate_bps == 0 || start == end {
        return Ok(0);
    }
    let (yf_num, yf_den) = year_fraction(start, end, conv);
    let num = (principal_cents as i128)
        .checked_mul(annual_rate_bps as i128)
        .and_then(|v| v.checked_mul(yf_num))
        .ok_or_else(|| "interestCents numerator overflowed i128".to_string())?;
    let den = 10_000i128
        .checked_mul(yf_den)
        .ok_or_else(|| "interestCents denominator overflowed i128".to_string())?;
    i128_to_i64_checked(round_rational(num, den, mode), "interestCents")
}

/// Exact interest in cents for `(principal_cents, annual_rate_bps)` over `[start, end)`.
pub fn interest_cents_for_interval(
    principal_cents: i64,
    annual_rate_bps: i64,
    start: Ymd,
    end: Ymd,
    conv: DayCountConvention,
    mode: RoundingMode,
) -> i64 {
    try_interest_cents_for_interval(principal_cents, annual_rate_bps, start, end, conv, mode)
        .expect("interest_cents_for_interval arithmetic overflow")
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarComparisonRow {
    pub convention: DayCountConvention,
    pub label: String,
    pub days: i64,
    pub basis_days: String,
    pub year_fraction_decimal: String,
    pub interest_cents: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarComparisonReport {
    pub start_date: String,
    pub end_date: String,
    pub actual_days: i64,
    pub months_between: i32,
    pub crosses_leap_year: bool,
    pub principal_cents: i64,
    pub annual_rate_bps: i64,
    pub rounding_mode: RoundingMode,
    pub rows: Vec<CalendarComparisonRow>,
    pub anchor_schedule_preview: Vec<String>,
}

pub fn compare_calendars(
    start_iso: &str,
    end_iso: &str,
    principal_cents: i64,
    annual_rate_bps: i64,
    rounding_mode: RoundingMode,
) -> Result<CalendarComparisonReport, String> {
    let start = Ymd::parse(start_iso).ok_or_else(|| format!("Invalid startDate: {}", start_iso))?;
    let end = Ymd::parse(end_iso).ok_or_else(|| format!("Invalid endDate: {}", end_iso))?;
    if end < start {
        return Err("endDate must be on or after startDate".into());
    }
    if !(0..=MAX_MONETARY_CENTS).contains(&principal_cents)
        || !(0..=100_000).contains(&annual_rate_bps)
    {
        return Err(format!(
            "principalCents must be 0..{} and annualRateBps must be 0..100000",
            MAX_MONETARY_CENTS
        ));
    }
    let mut crosses_leap_year = false;
    for y in start.year..=end.year {
        if is_leap_year(y) {
            crosses_leap_year = true;
            break;
        }
    }

    let rows = DayCountConvention::ALL
        .iter()
        .map(|&conv| {
            let days = days_between_convention(start, end, conv);
            let (yf_num, yf_den) = year_fraction(start, end, conv);
            let basis_days = match conv {
                DayCountConvention::ActualActual if start.year != end.year => {
                    format!("ISDA split ({}/{})", days_in_year(start.year), days_in_year(end.year))
                }
                DayCountConvention::ActualActual | DayCountConvention::ThirtyActual => {
                    days_in_year(start.year).to_string()
                }
                DayCountConvention::Actual365 => "365".into(),
                DayCountConvention::Actual360
                | DayCountConvention::Thirty360
                | DayCountConvention::Thirty360Us => "360".into(),
            };
            // Format year fraction to 6 decimal places via exact integer math
            let scaled_num = yf_num
                .checked_mul(1_000_000)
                .ok_or_else(|| "yearFraction overflowed i128".to_string())?;
            let scaled = round_rational(scaled_num, yf_den, RoundingMode::RoundHalfEven);
            let whole = scaled / 1_000_000;
            let frac = (scaled % 1_000_000).abs();
            let year_fraction_decimal = format!("{}.{:06}", whole, frac);
            let interest_cents = try_interest_cents_for_interval(
                principal_cents,
                annual_rate_bps,
                start,
                end,
                conv,
                rounding_mode,
            )?;
            Ok(CalendarComparisonRow {
                convention: conv,
                label: conv.label().into(),
                days,
                basis_days,
                year_fraction_decimal,
                interest_cents,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;

    // Demonstrate anchor-day preservation across 6 monthly steps from startDate
    let anchor_schedule_preview = (0..=5)
        .map(|m| start.add_months(m, Some(start.day)).to_iso())
        .collect();

    Ok(CalendarComparisonReport {
        start_date: start.to_iso(),
        end_date: end.to_iso(),
        actual_days: start.days_between(end),
        months_between: start.months_between(end),
        crosses_leap_year,
        principal_cents,
        annual_rate_bps,
        rounding_mode,
        rows,
        anchor_schedule_preview,
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdditivityRow {
    pub convention: DayCountConvention,
    pub label: String,
    pub days_ab: i64,
    pub days_bc: i64,
    pub days_sum: i64,
    pub days_ac: i64,
    pub days_additive: bool,
    pub fraction_additive: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarAdditivityReport {
    pub start_date: String,
    pub mid_date: String,
    pub end_date: String,
    pub rows: Vec<AdditivityRow>,
}

/// Checks interval additivity `[A -> B] + [B -> C] == [A -> C]` across all 6 conventions.
pub fn check_calendar_additivity(
    start_iso: &str,
    mid_iso: &str,
    end_iso: &str,
) -> Result<CalendarAdditivityReport, String> {
    let a = Ymd::parse(start_iso).ok_or_else(|| format!("Invalid startDate: {}", start_iso))?;
    let b = Ymd::parse(mid_iso).ok_or_else(|| format!("Invalid midDate: {}", mid_iso))?;
    let c = Ymd::parse(end_iso).ok_or_else(|| format!("Invalid endDate: {}", end_iso))?;
    if !(a <= b && b <= c) {
        return Err("Dates must satisfy startDate <= midDate <= endDate".into());
    }
    let rows = DayCountConvention::ALL
        .iter()
        .map(|&conv| {
            let days_ab = days_between_convention(a, b, conv);
            let days_bc = days_between_convention(b, c, conv);
            let days_ac = days_between_convention(a, c, conv);
            let (n1, d1) = year_fraction(a, b, conv);
            let (n2, d2) = year_fraction(b, c, conv);
            let (n3, d3) = year_fraction(a, c, conv);
            // n1/d1 + n2/d2 == n3/d3  <=>  (n1*d2 + n2*d1) * d3 == n3 * d1 * d2
            let lhs = n1
                .checked_mul(d2)
                .and_then(|a| n2.checked_mul(d1).and_then(|b| a.checked_add(b)))
                .and_then(|s| s.checked_mul(d3))
                .ok_or_else(|| "calendar additivity lhs overflowed i128".to_string())?;
            let rhs = n3
                .checked_mul(d1)
                .and_then(|v| v.checked_mul(d2))
                .ok_or_else(|| "calendar additivity rhs overflowed i128".to_string())?;
            let days_sum = checked_add_i64(days_ab, days_bc, "daysSum")?;
            Ok(AdditivityRow {
                convention: conv,
                label: conv.label().into(),
                days_ab,
                days_bc,
                days_sum,
                days_ac,
                days_additive: days_sum == days_ac,
                fraction_additive: lhs == rhs,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(CalendarAdditivityReport {
        start_date: a.to_iso(),
        mid_date: b.to_iso(),
        end_date: c.to_iso(),
        rows,
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PayoffQuoteReport {
    pub last_payment_date: String,
    pub payoff_date: String,
    pub convention: DayCountConvention,
    pub rounding_mode: RoundingMode,
    pub accrual_days: i64,
    pub principal_cents: i64,
    pub unpaid_fees_cents: i64,
    pub accrued_interest_cents: i64,
    pub per_diem_micro_cents: i64,
    pub total_payoff_cents: i64,
}

/// Exact day-level payoff quote with per-diem accrual in micro-cents (1 cent = 1,000,000 µ¢).
pub fn calculate_payoff_quote(
    principal_cents: i64,
    annual_rate_bps: i64,
    last_payment_iso: &str,
    payoff_iso: &str,
    conv: DayCountConvention,
    mode: RoundingMode,
    unpaid_fees_cents: i64,
) -> Result<PayoffQuoteReport, String> {
    let start = Ymd::parse(last_payment_iso)
        .ok_or_else(|| format!("Invalid lastPaymentDate: {}", last_payment_iso))?;
    let end = Ymd::parse(payoff_iso).ok_or_else(|| format!("Invalid payoffDate: {}", payoff_iso))?;
    if end < start {
        return Err("payoffDate must be on or after lastPaymentDate".into());
    }
    if !(0..=MAX_MONETARY_CENTS).contains(&principal_cents)
        || !(0..=MAX_MONETARY_CENTS).contains(&unpaid_fees_cents)
        || !(0..=100_000).contains(&annual_rate_bps)
    {
        return Err(format!(
            "Amounts must be 0..{} and annualRateBps 0..100000",
            MAX_MONETARY_CENTS
        ));
    }
    let accrual_days = days_between_convention(start, end, conv);
    let accrued_interest_cents =
        try_interest_cents_for_interval(principal_cents, annual_rate_bps, start, end, conv, mode)?;
    let basis = match conv {
        DayCountConvention::ActualActual | DayCountConvention::ThirtyActual => days_in_year(end.year) as i128,
        DayCountConvention::Actual365 => 365,
        _ => 360,
    };
    let per_diem_num = (principal_cents as i128)
        .checked_mul(annual_rate_bps as i128)
        .and_then(|v| v.checked_mul(1_000_000))
        .ok_or_else(|| "perDiemMicroCents numerator overflowed i128".to_string())?;
    let per_diem_micro_cents = i128_to_i64_checked(
        round_rational(per_diem_num, 10_000 * basis, RoundingMode::RoundHalfEven),
        "perDiemMicroCents",
    )?;
    let total_payoff_cents = checked_add_i64(
        checked_add_i64(principal_cents, accrued_interest_cents, "totalPayoffCents")?,
        unpaid_fees_cents,
        "totalPayoffCents",
    )?;
    Ok(PayoffQuoteReport {
        last_payment_date: start.to_iso(),
        payoff_date: end.to_iso(),
        convention: conv,
        rounding_mode: mode,
        accrual_days,
        principal_cents,
        unpaid_fees_cents,
        accrued_interest_cents,
        per_diem_micro_cents,
        total_payoff_cents,
    })
}
