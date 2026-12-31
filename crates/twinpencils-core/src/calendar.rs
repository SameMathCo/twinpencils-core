//! Canonical day-count calendars (ACTUAL/ACTUAL ISDA cross-year, ACTUAL/ACTUAL ICMA,
//! ACTUAL/360, ACTUAL/365, 30E/360, 30/360 (SIA) with Feb EOM, 30/ACTUAL additive)
//! and exact rational interest accrual.

use crate::date::{days_in_month, days_in_year, is_leap_year, Ymd};
use crate::rounding::{round_rational, RoundingMode};
use crate::{checked_add_i64, i128_to_i64_checked, MAX_MONETARY_CENTS};
use serde::{Deserialize, Serialize};

/// Exact rate in millionths (1% = 10_000, 1 bp = 100, e.g. 11.375% = 113_750).
pub const RATE_MILLIONTHS_DENOM: i128 = 1_000_000;

/// What `annualRateBps` holds when the input names no rate. A loan without interest says so with 0.
pub const RATE_NOT_GIVEN: i64 = i64::MIN;

pub(crate) fn rate_not_given() -> i64 {
    RATE_NOT_GIVEN
}

/// The same for a rate that is a fraction (`annualInterestRate: 0.12`).
pub(crate) fn fraction_not_given() -> f64 {
    f64::NAN
}

pub(crate) fn is_fraction_not_given(rate: &f64) -> bool {
    rate.is_nan()
}

pub(crate) fn is_rate_not_given(annual_rate_bps: &i64) -> bool {
    *annual_rate_bps == RATE_NOT_GIVEN
}

/// Convert optional `annualRatePct` (e.g. `11.375`) or `annualRateBps` (e.g. `1200`) into exact rate millionths.
pub fn resolve_rate_millionths(annual_rate_bps: i64, annual_rate_pct: Option<f64>) -> Result<i64, String> {
    if let Some(pct) = annual_rate_pct {
        if !pct.is_finite() || !(0.0..=1000.0).contains(&pct) {
            return Err("annualRatePct must be finite and within 0.0..=1000.0".into());
        }
        let m = (pct * 10_000.0).round() as i64;
        if !(0..=10_000_000).contains(&m) {
            return Err("annualRatePct out of supported bounds".into());
        }
        return Ok(m);
    }
    if annual_rate_bps == RATE_NOT_GIVEN {
        return Err("the interest rate is missing: give it in percent or in basis points, 0 for no interest".into());
    }
    if !(0..=100_000).contains(&annual_rate_bps) {
        return Err("annualRateBps must be 0..100000".into());
    }
    Ok(annual_rate_bps * 100)
}

fn gcd_i128(mut a: i128, mut b: i128) -> i128 {
    a = a.abs();
    b = b.abs();
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a.max(1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DayCountConvention {
    #[default]
    ActualActual,
    #[serde(rename = "ACTUAL_ACTUAL_ICMA")]
    ActualActualIcma,
    #[serde(rename = "ACTUAL_360")]
    Actual360,
    #[serde(rename = "ACTUAL_365")]
    Actual365,
    #[serde(rename = "THIRTY_360")]
    Thirty360,     // 30E/360 (Eurobond)
    #[serde(rename = "THIRTY_360_US")]
    Thirty360Us,   // 30/360 (SIA, FIX code 2, with Feb EOM; Bond Basis/FIX 1 has no Feb rule)
    ThirtyActual,  // 30E/360 numerator / Actual year denominator
}

impl DayCountConvention {
    pub const ALL: [DayCountConvention; 7] = [
        Self::ActualActual,
        Self::ActualActualIcma,
        Self::Actual360,
        Self::Actual365,
        Self::Thirty360,
        Self::Thirty360Us,
        Self::ThirtyActual,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::ActualActual => "ACTUAL/ACTUAL (ISDA)",
            Self::ActualActualIcma => "ACTUAL/ACTUAL (ICMA)",
            Self::Actual360 => "ACTUAL/360 (Money Market)",
            Self::Actual365 => "ACTUAL/365 (Fixed)",
            Self::Thirty360 => "30E/360 (Eurobond)",
            Self::Thirty360Us => "30/360 (SIA + Feb EOM)",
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

/// 30/360 (SIA, FIX code 2) day count including the end-of-February rule.
/// Note: 30/360 Bond Basis (FIX code 1 / ISDA 4.16(f) / MSRB G-33) has no February rule.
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
        | DayCountConvention::ActualActualIcma
        | DayCountConvention::Actual360
        | DayCountConvention::Actual365 => start.days_between(end),
        DayCountConvention::Thirty360 | DayCountConvention::ThirtyActual => days_30e_360(start, end),
        DayCountConvention::Thirty360Us => days_30u_360(start, end),
    }
}

fn shift_ym_anchored(year: i32, month: u8, delta_months: i32, anchor_day: u8) -> Option<Ymd> {
    let total = year.checked_mul(12)?.checked_add(month as i32 - 1)?.checked_add(delta_months)?;
    let y = total.div_euclid(12);
    if !(1..=9999).contains(&y) {
        return None;
    }
    let m = (total.rem_euclid(12) + 1) as u8;
    let d = anchor_day.clamp(1, 31).min(days_in_month(y, m));
    Ymd::new(y, m, d)
}

/// Exact Actual/Actual (ICMA) year fraction anchored to `anchor_day` (e.g. contract due day)
/// and `periods_per_year` (12 for monthly, 4 quarterly, 2 semi-annual, 1 annual, 24/26/52 sub-monthly).
/// Every whole payment period equals `1 / periods_per_year` regardless of month length or leap year;
/// for 24 (semi-monthly) and any non-divisor frequency, a whole month equals `1 / 12` and its
/// sub-stretches share it by actual days (#205);
/// fractional stretches divide actual days by the exact length of the enclosing payment period.
pub fn year_fraction_icma(
    start: Ymd,
    end: Ymd,
    anchor_day: u8,
    periods_per_year: u32,
) -> (i128, i128) {
    if start == end {
        return (0, 1);
    }
    let sign: i128 = if end < start { -1 } else { 1 };
    let (a, b) = if end < start { (end, start) } else { (start, end) };

    // Non-month-multiple frequencies (weekly=52, biweekly=26)
    if periods_per_year == 52 {
        let g = gcd_i128(a.days_between(b) as i128, 52 * 7);
        return (sign * (a.days_between(b) as i128) / g, (52 * 7) / g);
    }
    if periods_per_year == 26 {
        let g = gcd_i128(a.days_between(b) as i128, 26 * 14);
        return (sign * (a.days_between(b) as i128) / g, (26 * 14) / g);
    }

    let (step_months, ppy): (i32, i128) = match periods_per_year {
        12 => (1, 12),
        6 => (2, 6),
        4 => (3, 4),
        3 => (4, 3),
        2 => (6, 2),
        1 => (12, 1),
        // Semi-monthly (24) and any non-divisor frequency walk whole months of 1/12 year
        // and split each month by actual days so 12 whole months always equal 1 year (#205).
        _ => (1, 12),
    };
    let anchor = anchor_day.clamp(1, 31);
    let a_boundary = Ymd::new(a.year, a.month, anchor.min(days_in_month(a.year, a.month))).unwrap();

    // Find enclosing anchor boundaries prev_b <= a < next_b when step_months == 1 (or step_months > 1)
    let (d0, len0, after_lead) = if a == a_boundary {
        (0i128, 1i128, a)
    } else {
        let (prev_b, next_b) = if a < a_boundary {
            let pb = shift_ym_anchored(a.year, a.month, -step_months, anchor).unwrap_or(a);
            (pb, a_boundary)
        } else {
            let nb = shift_ym_anchored(a.year, a.month, step_months, anchor);
            match nb {
                Some(n) => (a_boundary, n),
                None => {
                    let len = days_in_month(a.year, a.month) as i128;
                    let rem = a.days_between(b) as i128;
                    let den = ppy * len;
                    let g = gcd_i128(rem, den);
                    return (sign * rem / g, den / g);
                }
            }
        };
        let len = prev_b.days_between(next_b).max(1) as i128;
        if b <= next_b {
            let d = a.days_between(b) as i128;
            let den = ppy * len;
            let g = gcd_i128(d, den);
            return (sign * d / g, den / g);
        }
        (a.days_between(next_b) as i128, len, next_b)
    };

    // Advance whole periods in O(1) from `after_lead` (which sits on an anchor boundary)
    let month_diff = (b.year - after_lead.year) * 12 + (b.month as i32 - after_lead.month as i32);
    let mut whole_periods = (month_diff / step_months).max(0);
    while whole_periods > 0 {
        if let Some(cand) = shift_ym_anchored(after_lead.year, after_lead.month, whole_periods * step_months, anchor) {
            if cand <= b {
                break;
            }
        }
        whole_periods -= 1;
    }
    let cur = shift_ym_anchored(after_lead.year, after_lead.month, whole_periods * step_months, anchor)
        .unwrap_or(after_lead);
    let (d_tail, len_tail) = if cur == b {
        (0i128, 1i128)
    } else {
        let len = match shift_ym_anchored(cur.year, cur.month, step_months, anchor) {
            Some(next) => cur.days_between(next).max(1) as i128,
            None => (days_in_month(cur.year, cur.month) as i128) * (step_months as i128),
        };
        (cur.days_between(b) as i128, len)
    };

    // Combine (d0/len0 + whole_periods + d_tail/len_tail) / ppy
    let num = d0 * len_tail + (whole_periods as i128) * len0 * len_tail + d_tail * len0;
    let den = ppy * len0 * len_tail;
    let g = gcd_i128(num, den);
    (sign * num / g, den / g)
}

/// Due-day-aware 30E/360 count (#42): when a date is the last day of February and the loan's
/// `anchor_day` is later (29, 30, or 31), count it as `anchor_day.min(30)`. Every monthly
/// payment period (including Jan->Feb->Mar across normal & leap years) equals exactly 30 days,
/// and splitting any month at any intermediate day is strictly additive.
pub fn days_30_360_anchored(start: Ymd, end: Ymd, anchor_day: u8) -> i64 {
    let eff_day = |d: Ymd| -> i64 {
        let feb_last = d.month == 2 && d.day == days_in_month(d.year, 2);
        if feb_last && anchor_day > d.day {
            anchor_day.min(30) as i64
        } else {
            d.day.min(30) as i64
        }
    };
    let d1 = eff_day(start);
    let d2 = eff_day(end);
    (end.year as i64 - start.year as i64) * 360
        + (end.month as i64 - start.month as i64) * 30
        + (d2 - d1)
}

/// Internal bit-flags packed into `anchor_day` for `THIRTY_360_US` inside multi-stretch loan timelines (#166).
/// Never stored in `period_anchor_days` or `closing_snapshot`. Plain `1..=31` values decode to `(d, d >= 30)`.
pub(crate) const US30_NO_CLAMP_31_BIT: u8 = 0x40;
pub(crate) const US30_CLAMP_31_BIT: u8 = 0x80;

#[inline]
pub(crate) fn encode_us30_anchor(feb_day: u8, clamp_31st: bool) -> u8 {
    let base = feb_day & 0x3F;
    if clamp_31st {
        base | US30_CLAMP_31_BIT
    } else {
        base | US30_NO_CLAMP_31_BIT
    }
}

#[inline]
pub(crate) fn decode_us30_anchor(code: u8) -> (u8, bool) {
    if (code & US30_CLAMP_31_BIT) != 0 {
        (code & 0x3F, true)
    } else if (code & US30_NO_CLAMP_31_BIT) != 0 {
        (code & 0x3F, false)
    } else {
        (code, code >= 30)
    }
}

/// Internal bit-flags packed into `anchor_day` for `ACTUAL_ACTUAL_ICMA` inside multi-stretch
/// timelines after `FREQUENCY` changes (#205). Never stored in `period_anchor_days` or
/// `closing_snapshot`. Plain `1..=31` values use the caller's `periods_per_year`.
pub(crate) const ICMA_MONTH_WALK_BIT: u8 = 0x40;
pub(crate) const ICMA_DAYS_364_BIT: u8 = 0x80;

#[inline]
pub(crate) fn encode_icma_anchor(anchor_day: u8, is_364_day_freq: bool) -> u8 {
    let base = anchor_day & 0x3F;
    if is_364_day_freq {
        base | ICMA_DAYS_364_BIT
    } else {
        base | ICMA_MONTH_WALK_BIT
    }
}

/// Whether the 31st counts as day 30 in the loan period that starts on `from` and ends on `due` (`THIRTY_360_US`).
/// Yes when the period starts on day 30 (the US rule; the end of February is day 30 too when the bill was due later in the month, #42), and yes when
/// the loan is due at the end of the month: a due date on the 31st is the same day 30 as one on April 30 or February 28. If only the start decided,
/// the period up to the 31st would charge a day 31 and the next one would start from day 30: one day too many (#54, #166, #201, #210).
pub(crate) fn us30_period_clamps_31st(from: Ymd, due: Option<Ymd>, due_day: u8) -> bool {
    let from_day = if from.is_end_of_february() {
        from.day.max(due_day)
    } else {
        from.day
    };
    from_day >= 30 || due_day == 31 || due.is_some_and(|d| d.day == 31)
}

/// The same for the rest of a period that a new agreement or rhythm cuts on `eff`. `before` is the code the interest up to `eff` was counted with:
/// signed on a 31st, the rest starts from the day number the first part ended on whenever `due.day != 31` (including when the new schedule's `due_day`
/// is 31, e.g. `SEMI_MONTHLY [15, 31]` with `firstDueDate: Jun 15`), so that day isn't charged twice (#201, #210).
pub(crate) fn us30_rest_clamps_31st(before: Option<u8>, eff: Ymd, due: Ymd, due_day: u8) -> bool {
    match before {
        Some(code) if eff.day == 31 && due.day != 31 => decode_us30_anchor(code).1,
        _ => us30_period_clamps_31st(eff, Some(due), due_day),
    }
}

/// Whether the period that ends on a due date moved to `new_due` counts from the new due day.
/// Only with 30/360 (`THIRTY_360` / `THIRTY_360_US`), where the end of February stands for the
/// due day and the periods before and after it must use the same day number (#201, #210, #215).
/// `ACTUAL_ACTUAL_ICMA` measures the transition period from the previous due day so a later date
/// never costs less.
pub(crate) fn moved_period_takes_new_due_day(conv: DayCountConvention, new_due: Ymd) -> bool {
    matches!(conv, DayCountConvention::Thirty360 | DayCountConvention::Thirty360Us)
        && new_due.is_end_of_february()
}

/// Additive anchored 30/360 (SIA) count (#42, #54, #166):
/// Assigns every date a single monotonically non-decreasing position
/// `P(x) = 360*y + 30*m + d_eff(x)` where:
/// - Feb EOM becomes `feb_anchor_day.min(30)` when `feb_anchor_day > x.day` (#42; pass `0` to disable for Weekly/BiWeekly, #87);
/// - the 31st becomes `30` when `clamp_31st` is true;
/// - all other days remain `x.day`.
///
/// Because `days(a, b) = P(b) - P(a)`, splitting any period at any intermediate date (including the 31st) is strictly additive.
pub(crate) fn days_30u_360_with_rules(start: Ymd, end: Ymd, feb_anchor_day: u8, clamp_31st: bool) -> i64 {
    let eff_pos = |x: Ymd| -> i64 {
        let feb_eom = x.month == 2 && x.day == days_in_month(x.year, 2);
        let d = if feb_eom && feb_anchor_day > x.day {
            feb_anchor_day.min(30) as i64
        } else if x.day == 31 && clamp_31st {
            30
        } else {
            x.day as i64
        };
        (x.year as i64) * 360 + (x.month as i64) * 30 + d
    };
    eff_pos(end) - eff_pos(start)
}

/// Due-day-aware 30/360 (SIA) count (#42 + #54 + #166):
/// Uses a single date position per anchor so splitting a month on the 31st is strictly additive
/// (no phantom extra day when a payment falls on the 31st). Plain `anchor_day` values `1..=31`
/// clamp the 31st to 30 iff `anchor_day >= 30`; internal packed codes may override `feb_anchor_day`
/// and `clamp_31st` independently for period-1 start-date rules and Weekly/BiWeekly loans.
pub fn days_30u_360_anchored(start: Ymd, end: Ymd, anchor_day: u8) -> i64 {
    let (feb_anchor_day, clamp_31st) = decode_us30_anchor(anchor_day);
    days_30u_360_with_rules(start, end, feb_anchor_day, clamp_31st)
}

/// Anchor-aware day count matching `year_fraction_with_anchor` for accrual line display (#166).
pub(crate) fn days_between_convention_with_anchor(
    start: Ymd,
    end: Ymd,
    conv: DayCountConvention,
    anchor_day: Option<u8>,
) -> i64 {
    if start == end {
        return 0;
    }
    if let Some(ad) = anchor_day {
        if conv == DayCountConvention::Thirty360 {
            return days_30_360_anchored(start, end, ad);
        }
        if conv == DayCountConvention::Thirty360Us {
            return days_30u_360_anchored(start, end, ad);
        }
    }
    days_between_convention(start, end, conv)
}

/// Total anchor-aware day count over `[from, to)` honoring anchor-schedule transitions (#166).
pub(crate) fn days_across_anchors(
    from: Ymd,
    to: Ymd,
    conv: DayCountConvention,
    default_anchor_day: Option<u8>,
    anchor_schedule: &[(Ymd, u8)],
) -> i64 {
    if from == to {
        return 0;
    }
    let uses_anchor = matches!(
        conv,
        DayCountConvention::Thirty360 | DayCountConvention::Thirty360Us
    );
    if !uses_anchor {
        return days_between_convention(from, to, conv);
    }
    if to < from {
        return -days_across_anchors(to, from, conv, default_anchor_day, anchor_schedule);
    }
    let anchor_at = |d: Ymd| -> Option<u8> {
        anchor_schedule
            .iter()
            .rev()
            .find(|(ad, _)| *ad <= d)
            .map(|(_, day)| *day)
            .or(default_anchor_day)
    };
    let mut cuts: Vec<Ymd> = anchor_schedule
        .iter()
        .map(|&(d, _)| d)
        .filter(|&d| d > from && d < to)
        .collect();
    cuts.sort();
    cuts.dedup();
    cuts.push(to);

    let mut cur = from;
    let mut total = 0i64;
    for end in cuts {
        if end <= cur {
            continue;
        }
        total = total.saturating_add(days_between_convention_with_anchor(
            cur,
            end,
            conv,
            anchor_at(cur),
        ));
        cur = end;
    }
    total
}

/// Exact year-fraction as `(numerator, denominator)` with `denominator > 0`,
/// using optional ICMA anchor day and frequency when `conv == ActualActualIcma`,
/// and due-day-aware Feb-EOM 30/360 when `anchor_day` is supplied for 30/360 (#42, #54).
pub fn year_fraction_with_anchor(
    start: Ymd,
    end: Ymd,
    conv: DayCountConvention,
    anchor_day: Option<u8>,
    periods_per_year: u32,
) -> (i128, i128) {
    if conv == DayCountConvention::ActualActualIcma {
        let raw = anchor_day.unwrap_or(start.day);
        let (anc, ppy) = if (raw & ICMA_DAYS_364_BIT) != 0 {
            (raw & 0x3F, 52)
        } else if (raw & ICMA_MONTH_WALK_BIT) != 0 {
            (raw & 0x3F, 12)
        } else {
            (raw, periods_per_year)
        };
        return year_fraction_icma(start, end, anc, ppy);
    }
    if let Some(ad) = anchor_day {
        if conv == DayCountConvention::Thirty360 {
            return (days_30_360_anchored(start, end, ad) as i128, 360);
        }
        if conv == DayCountConvention::Thirty360Us {
            return (days_30u_360_anchored(start, end, ad) as i128, 360);
        }
    }
    year_fraction(start, end, conv)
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
        DayCountConvention::ActualActualIcma => year_fraction_icma(start, end, start.day, 12),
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

/// Checked exact interest in cents for `(principal_cents, rate_millionths)` over `[start, end)`
/// with optional ICMA anchor day and frequency (`rate_millionths`: `120_000` = `12.00%`, `113_750` = `11.375%`).
#[allow(clippy::too_many_arguments)]
pub fn try_interest_cents_exact(
    principal_cents: i64,
    rate_millionths: i64,
    start: Ymd,
    end: Ymd,
    conv: DayCountConvention,
    mode: RoundingMode,
    anchor_day: Option<u8>,
    periods_per_year: u32,
) -> Result<i64, String> {
    if principal_cents == 0 || rate_millionths == 0 || start == end {
        return Ok(0);
    }
    let (yf_num, yf_den) = year_fraction_with_anchor(start, end, conv, anchor_day, periods_per_year);
    let num = (principal_cents as i128)
        .checked_mul(rate_millionths as i128)
        .and_then(|v| v.checked_mul(yf_num))
        .ok_or_else(|| "interestCents numerator overflowed i128".to_string())?;
    let den = RATE_MILLIONTHS_DENOM
        .checked_mul(yf_den)
        .ok_or_else(|| "interestCents denominator overflowed i128".to_string())?;
    i128_to_i64_checked(round_rational(num, den, mode), "interestCents")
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
                DayCountConvention::ActualActualIcma => {
                    format!("ICMA (12 x {}d)", days_in_month(start.year, start.month))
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

/// Compare all 7 day-count conventions across `[start_iso, end_iso)` with optional sub-bp `annual_rate_pct` (#104).
pub fn compare_calendars_with_rate_pct(
    start_iso: &str,
    end_iso: &str,
    principal_cents: i64,
    annual_rate_bps: i64,
    annual_rate_pct: Option<f64>,
    rounding_mode: RoundingMode,
) -> Result<CalendarComparisonReport, String> {
    let start = Ymd::parse(start_iso).ok_or_else(|| format!("Invalid startDate: {}", start_iso))?;
    let end = Ymd::parse(end_iso).ok_or_else(|| format!("Invalid endDate: {}", end_iso))?;
    if end < start {
        return Err("endDate must be on or after startDate".into());
    }
    if !(0..=MAX_MONETARY_CENTS).contains(&principal_cents) {
        return Err(format!("principalCents must be 0..{}", MAX_MONETARY_CENTS));
    }
    let rate_m = resolve_rate_millionths(annual_rate_bps, annual_rate_pct)?;
    let display_bps = (rate_m + 50) / 100;

    let mut crosses_leap_year = false;
    for y in start.year..=end.year {
        if is_leap_year(y) {
            let feb29 = Ymd::new(y, 2, 29).unwrap();
            if feb29 >= start && feb29 < end {
                crosses_leap_year = true;
                break;
            }
        }
    }

    let rows = DayCountConvention::ALL
        .iter()
        .map(|&conv| {
            let days = days_between_convention(start, end, conv);
            let (num, den) = year_fraction(start, end, conv);
            let basis_days = match conv {
                DayCountConvention::ActualActual | DayCountConvention::ThirtyActual => {
                    if start.year == end.year {
                        format!("{}", days_in_year(start.year))
                    } else {
                        "365/366 (ISDA split)".into()
                    }
                }
                DayCountConvention::ActualActualIcma => "ICMA (period length)".into(),
                DayCountConvention::Actual365 => "365".into(),
                _ => "360".into(),
            };
            let year_fraction_decimal = format!("{:.8}", (num as f64) / (den as f64));
            let interest_cents = try_interest_cents_exact(
                principal_cents,
                rate_m,
                start,
                end,
                conv,
                rounding_mode,
                None,
                12,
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
        annual_rate_bps: display_bps,
        rounding_mode,
        rows,
        anchor_schedule_preview,
    })
}

/// Exact day-level payoff quote with per-diem accrual in micro-cents (1 cent = 1,000,000 µ¢),
/// supporting optional sub-bp `annual_rate_pct` (#104).
#[allow(clippy::too_many_arguments)]
pub fn calculate_payoff_quote_with_rate_pct(
    principal_cents: i64,
    annual_rate_bps: i64,
    annual_rate_pct: Option<f64>,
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
    {
        return Err(format!("Amounts must be 0..{}", MAX_MONETARY_CENTS));
    }
    let rate_m = resolve_rate_millionths(annual_rate_bps, annual_rate_pct)?;
    let accrual_days = days_between_convention(start, end, conv);
    let accrued_interest_cents = try_interest_cents_exact(
        principal_cents,
        rate_m,
        start,
        end,
        conv,
        mode,
        None,
        12,
    )?;
    let basis = match conv {
        DayCountConvention::ActualActual | DayCountConvention::ThirtyActual => days_in_year(end.year) as i128,
        DayCountConvention::ActualActualIcma => 12 * (days_in_month(end.year, end.month) as i128),
        DayCountConvention::Actual365 => 365,
        _ => 360,
    };
    let per_diem_num = (principal_cents as i128)
        .checked_mul(rate_m as i128)
        .ok_or_else(|| "perDiemMicroCents numerator overflowed i128".to_string())?;
    let per_diem_micro_cents = i128_to_i64_checked(
        round_rational(per_diem_num, basis, RoundingMode::RoundHalfEven),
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
    calculate_payoff_quote_with_rate_pct(
        principal_cents,
        annual_rate_bps,
        None,
        last_payment_iso,
        payoff_iso,
        conv,
        mode,
        unpaid_fees_cents,
    )
}
