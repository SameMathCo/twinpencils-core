//! Closed-end lending extensions:
//! - Odd-days placement rules (`M-3`): `UNIFIED` (default), `BEFORE_FULL_MONTHS` (NY 3 NYCRR 401.10(b)),
//!   `AFTER_FULL_MONTHS` (MN R. 2675.4170).
//! - Ignore-leap-day option (`D-4`): excludes Feb 29 from actual-day conventions.
//! - Interest compounding modes: `NONE` (US Rule `I-4`), `DAILY`, `MONTHLY`, `SEMI_ANNUAL` (Canadian mortgage).
//! - Precomputed interest rebates (`E-1`): `ACTUARIAL` and `RULE_OF_78` (with 15 U.S.C. § 1615(b) >61-month warning).

use crate::calendar::{
    days_between_convention, resolve_rate_millionths, try_interest_cents_exact,
    DayCountConvention, RATE_MILLIONTHS_DENOM,
};
use crate::date::{days_in_month, is_leap_year, Ymd};
use crate::fixed_monthly::try_level_payment_cents_millionths;
use crate::rounding::{round_rational, RoundingMode};
use crate::{i128_to_i64_checked, MAX_MONETARY_CENTS};
use serde::{Deserialize, Serialize};

/// Odd-day placement convention for periods longer than one month (Rule `M-3`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OddDaysPlacement {
    /// Count the period in one piece using the selected `DayCountConvention` (default).
    #[default]
    Unified,
    /// New York (3 NYCRR 401.10(b)) / Appendix J: count full months backward from `endDate`; odd days sit at the start (`1/30` month each).
    BeforeFullMonths,
    /// Minnesota (R. 2675.4170): count full months forward from `startDate`; odd days sit at the end (`1/30` month each).
    AfterFullMonths,
}

/// Interest compounding convention within a calculation interval.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum InterestCompounding {
    /// Simple interest (US Rule, Story v. Livingston — default).
    #[default]
    None,
    /// Daily compounding: `(1 + r/base)^days - 1`.
    Daily,
    /// Monthly compounding: `(1 + r/12)^(12*t) - 1`.
    Monthly,
    /// Semi-annual compounding (Canadian fixed-rate mortgage): `(1 + r/2)^(2*t) - 1`.
    SemiAnnual,
}

/// Input for [`calculate_period_interest`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PeriodInterestInput {
    pub start_date: String,
    pub end_date: String,
    pub principal_cents: i64,
    #[serde(default)]
    pub annual_rate_bps: i64,
    #[serde(default)]
    pub annual_rate_pct: Option<f64>,
    #[serde(default)]
    pub convention: DayCountConvention,
    #[serde(default)]
    pub rounding_mode: RoundingMode,
    #[serde(default)]
    pub odd_days_placement: OddDaysPlacement,
    #[serde(default)]
    pub ignore_leap_day: bool,
    #[serde(default)]
    pub interest_compounding: InterestCompounding,
    #[serde(default)]
    pub due_day: Option<u8>,
}

/// Output from [`calculate_period_interest`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeriodInterestReport {
    pub start_date: String,
    pub end_date: String,
    pub principal_cents: i64,
    pub annual_rate_pct: f64,
    pub convention: DayCountConvention,
    pub rounding_mode: RoundingMode,
    pub odd_days_placement: OddDaysPlacement,
    pub ignore_leap_day: bool,
    pub interest_compounding: InterestCompounding,
    pub full_months: u32,
    pub odd_days: i64,
    pub leap_days_ignored: i64,
    pub simple_interest_cents: i64,
    pub interest_cents: i64,
    pub compounding_delta_cents: i64,
    pub effective_annual_rate_pct: f64,
}

/// Count how many February 29 dates fall in `[start, end)` (half-open).
pub fn count_leap_days_in_interval(start: Ymd, end: Ymd) -> i64 {
    if end <= start {
        return 0;
    }
    let mut count = 0i64;
    for y in start.year..=end.year {
        if is_leap_year(y) {
            if let Some(feb29) = Ymd::new(y, 2, 29) {
                if feb29 >= start && feb29 < end {
                    count += 1;
                }
            }
        }
    }
    count
}

fn step_months_clamped(d: Ymd, delta: i32) -> Ymd {
    let total = d.year * 12 + d.month as i32 - 1 + delta;
    let y = total.div_euclid(12);
    let m = (total.rem_euclid(12) + 1) as u8;
    let day = d.day.min(days_in_month(y, m));
    Ymd::new(y, m, day).expect("clamped civil date")
}

fn split_months_and_odd_days(
    start: Ymd,
    end: Ymd,
    placement: OddDaysPlacement,
) -> (u32, i64, i64) {
    if end <= start {
        return (0, 0, 0);
    }
    match placement {
        OddDaysPlacement::Unified => (0, start.days_between(end), 0),
        OddDaysPlacement::BeforeFullMonths => {
            let mut m = ((end.year - start.year) * 12 + end.month as i32 - start.month as i32).max(0);
            while m > 0 && step_months_clamped(end, -m) < start {
                m -= 1;
            }
            let anchor = step_months_clamped(end, -m);
            let odd = start.days_between(anchor).max(0);
            let leap_in_odd = count_leap_days_in_interval(start, anchor);
            (m as u32, odd, leap_in_odd)
        }
        OddDaysPlacement::AfterFullMonths => {
            let mut m = ((end.year - start.year) * 12 + end.month as i32 - start.month as i32).max(0);
            while m > 0 && step_months_clamped(start, m) > end {
                m -= 1;
            }
            let anchor = step_months_clamped(start, m);
            let odd = anchor.days_between(end).max(0);
            let leap_in_odd = count_leap_days_in_interval(anchor, end);
            (m as u32, odd, leap_in_odd)
        }
    }
}

fn simple_interest_fraction(
    input: &PeriodInterestInput,
    start: Ymd,
    end: Ymd,
    rate_millionths: i64,
) -> Result<(i64, u32, i64, i64, f64), String> {
    let principal = input.principal_cents;
    let convention = input.convention;
    let rounding_mode = input.rounding_mode;
    let placement = input.odd_days_placement;
    let ignore_leap_day = input.ignore_leap_day;
    let due_day = input.due_day;
    if end <= start || principal == 0 || rate_millionths == 0 {
        return Ok((0, 0, 0, 0, 0.0));
    }
    let total_leap_days = if ignore_leap_day {
        count_leap_days_in_interval(start, end)
    } else {
        0
    };
    match placement {
        OddDaysPlacement::BeforeFullMonths | OddDaysPlacement::AfterFullMonths => {
            let (full_months, raw_odd, leap_in_odd) = split_months_and_odd_days(start, end, placement);
            let leap_ignored = if ignore_leap_day { leap_in_odd } else { 0 };
            let eff_odd = (raw_odd - leap_ignored).max(0);
            // Each full month = 1/12 year = 30/360; each odd day = 1/30 month = 1/360 year.
            let num_days = (full_months as i128) * 30 + (eff_odd as i128);
            let num = (principal as i128) * (rate_millionths as i128) * num_days;
            let den = RATE_MILLIONTHS_DENOM * 360;
            let cents = i128_to_i64_checked(round_rational(num, den, rounding_mode), "periodInterestCents")?;
            let year_frac = (num_days as f64) / 360.0;
            Ok((cents, full_months, eff_odd, leap_ignored, year_frac))
        }
        OddDaysPlacement::Unified => {
            let actual_days = start.days_between(end);
            let is_actual_num = matches!(
                convention,
                DayCountConvention::ActualActual
                    | DayCountConvention::ActualActualIcma
                    | DayCountConvention::Actual360
                    | DayCountConvention::Actual365
            );
            if ignore_leap_day && is_actual_num && total_leap_days > 0 {
                let eff_days = (actual_days - total_leap_days).max(0);
                let den_days: i128 = match convention {
                    DayCountConvention::Actual360 => 360,
                    DayCountConvention::Actual365
                    | DayCountConvention::ActualActual
                    | DayCountConvention::ActualActualIcma => 365,
                    _ => 360,
                };
                let num = (principal as i128) * (rate_millionths as i128) * (eff_days as i128);
                let den = RATE_MILLIONTHS_DENOM * den_days;
                let cents = i128_to_i64_checked(round_rational(num, den, rounding_mode), "periodInterestCents")?;
                Ok((cents, 0, eff_days, total_leap_days, (eff_days as f64) / (den_days as f64)))
            } else {
                let cents = try_interest_cents_exact(
                    principal,
                    rate_millionths,
                    start,
                    end,
                    convention,
                    rounding_mode,
                    due_day,
                    12,
                )?;
                let conv_days = days_between_convention(start, end, convention);
                let year_frac = match convention {
                    DayCountConvention::Actual360 | DayCountConvention::Thirty360 | DayCountConvention::Thirty360Us => {
                        (conv_days as f64) / 360.0
                    }
                    DayCountConvention::Actual365 => (conv_days as f64) / 365.0,
                    DayCountConvention::ActualActual | DayCountConvention::ActualActualIcma | DayCountConvention::ThirtyActual => {
                        let base = if is_leap_year(start.year) { 366.0 } else { 365.0 };
                        (conv_days as f64) / base
                    }
                };
                Ok((cents, 0, conv_days, 0, year_frac.max(0.0)))
            }
        }
    }
}

/// Calculate period interest supporting NY/MN odd-days placement (`M-3`), ignore-Feb-29 (`D-4`),
/// and optional compounding (`DAILY`, `MONTHLY`, `SEMI_ANNUAL` Canadian mortgage).
pub fn calculate_period_interest(input: &PeriodInterestInput) -> Result<PeriodInterestReport, String> {
    let start = Ymd::parse(&input.start_date)
        .ok_or_else(|| format!("Invalid startDate: {}", input.start_date))?;
    let end = Ymd::parse(&input.end_date)
        .ok_or_else(|| format!("Invalid endDate: {}", input.end_date))?;
    if end < start {
        return Err("endDate must not precede startDate".into());
    }
    if !(0..=MAX_MONETARY_CENTS).contains(&input.principal_cents) {
        return Err(format!("principalCents must be 0..={}", MAX_MONETARY_CENTS));
    }
    if let Some(d) = input.due_day {
        if !(1..=31).contains(&d) {
            return Err("dueDay must be 1..=31".into());
        }
    }
    let rate_millionths = resolve_rate_millionths(input.annual_rate_bps, input.annual_rate_pct)?;
    let annual_rate_pct = (rate_millionths as f64) / 10_000.0;
    let r = (rate_millionths as f64) / (RATE_MILLIONTHS_DENOM as f64);

    let (simple_cents, full_months, odd_days, leap_days_ignored, year_frac) =
        simple_interest_fraction(input, start, end, rate_millionths)?;

    let (interest_cents, eff_annual_rate_pct) = match input.interest_compounding {
        InterestCompounding::None => (simple_cents, annual_rate_pct),
        InterestCompounding::Daily => {
            let base = match input.convention {
                DayCountConvention::Actual360 | DayCountConvention::Thirty360 | DayCountConvention::Thirty360Us => 360.0,
                DayCountConvention::Actual365 => 365.0,
                _ => {
                    if !input.ignore_leap_day && is_leap_year(start.year) {
                        366.0
                    } else {
                        365.0
                    }
                }
            };
            let n = year_frac * base;
            let factor = (1.0 + r / base).powf(n) - 1.0;
            let cents_f = (input.principal_cents as f64) * factor;
            if !cents_f.is_finite() {
                return Err("Daily compounding interest overflowed finite bounds".into());
            }
            let cents = round_f64_cents(cents_f, input.rounding_mode)?;
            let ear = ((1.0 + r / base).powf(base) - 1.0) * 100.0;
            (cents, (ear * 10_000.0).round() / 10_000.0)
        }
        InterestCompounding::Monthly => {
            let factor = (1.0 + r / 12.0).powf(12.0 * year_frac) - 1.0;
            let cents_f = (input.principal_cents as f64) * factor;
            if !cents_f.is_finite() {
                return Err("Monthly compounding interest overflowed finite bounds".into());
            }
            let cents = round_f64_cents(cents_f, input.rounding_mode)?;
            let ear = ((1.0 + r / 12.0).powi(12) - 1.0) * 100.0;
            (cents, (ear * 10_000.0).round() / 10_000.0)
        }
        InterestCompounding::SemiAnnual => {
            let factor = (1.0 + r / 2.0).powf(2.0 * year_frac) - 1.0;
            let cents_f = (input.principal_cents as f64) * factor;
            if !cents_f.is_finite() {
                return Err("Semi-annual compounding interest overflowed finite bounds".into());
            }
            let cents = round_f64_cents(cents_f, input.rounding_mode)?;
            let ear = ((1.0 + r / 2.0).powi(2) - 1.0) * 100.0;
            (cents, (ear * 10_000.0).round() / 10_000.0)
        }
    };

    Ok(PeriodInterestReport {
        start_date: input.start_date.clone(),
        end_date: input.end_date.clone(),
        principal_cents: input.principal_cents,
        annual_rate_pct,
        convention: input.convention,
        rounding_mode: input.rounding_mode,
        odd_days_placement: input.odd_days_placement,
        ignore_leap_day: input.ignore_leap_day,
        interest_compounding: input.interest_compounding,
        full_months,
        odd_days,
        leap_days_ignored,
        simple_interest_cents: simple_cents,
        interest_cents,
        compounding_delta_cents: interest_cents - simple_cents,
        effective_annual_rate_pct: eff_annual_rate_pct,
    })
}

fn round_f64_cents(val: f64, mode: RoundingMode) -> Result<i64, String> {
    if !val.is_finite() {
        return Err("Non-finite interest value".into());
    }
    let scale = 1_000_000i128;
    let scaled = (val * (scale as f64)).round() as i128;
    i128_to_i64_checked(round_rational(scaled, scale, mode), "compoundedInterestCents")
}

/// Rebate method for precomputed consumer-loan interest (Rule `E-1`, 15 U.S.C. § 1615(b)).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PrecomputedRebateMethod {
    #[default]
    Actuarial,
    #[serde(rename = "RULE_OF_78")]
    RuleOf78,
}

/// Input for [`calculate_precomputed_rebate`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PrecomputedRebateInput {
    pub principal_cents: i64,
    pub total_precomputed_interest_cents: i64,
    pub total_months: u32,
    pub elapsed_months: u32,
    #[serde(default)]
    pub annual_rate_bps: i64,
    #[serde(default)]
    pub annual_rate_pct: Option<f64>,
    #[serde(default)]
    pub method: PrecomputedRebateMethod,
    #[serde(default)]
    pub rounding_mode: RoundingMode,
}

/// Output from [`calculate_precomputed_rebate`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrecomputedRebateReport {
    pub method: PrecomputedRebateMethod,
    pub total_months: u32,
    pub elapsed_months: u32,
    pub remaining_months: u32,
    pub total_precomputed_interest_cents: i64,
    pub earned_interest_cents: i64,
    pub unearned_rebate_cents: i64,
    pub warnings: Vec<String>,
}

/// Calculate unearned precomputed interest rebate on early payoff (Rule `E-1`, 15 U.S.C. § 1615(b)).
/// Emits `RULE_OF_78_PROHIBITED_OVER_61_MONTHS` when `RULE_OF_78` is used with `totalMonths > 61`.
pub fn calculate_precomputed_rebate(input: &PrecomputedRebateInput) -> Result<PrecomputedRebateReport, String> {
    if !(1..=MAX_MONETARY_CENTS).contains(&input.principal_cents) {
        return Err(format!("principalCents must be 1..={}", MAX_MONETARY_CENTS));
    }
    if !(0..=MAX_MONETARY_CENTS).contains(&input.total_precomputed_interest_cents) {
        return Err(format!(
            "totalPrecomputedInterestCents must be 0..={}",
            MAX_MONETARY_CENTS
        ));
    }
    if !(1..=480).contains(&input.total_months) {
        return Err("totalMonths must be 1..=480".into());
    }
    if input.elapsed_months > input.total_months {
        return Err("elapsedMonths must not exceed totalMonths".into());
    }

    let remaining = input.total_months - input.elapsed_months;
    let mut warnings = Vec::new();
    if input.method == PrecomputedRebateMethod::RuleOf78 && input.total_months > 61 {
        warnings.push("RULE_OF_78_PROHIBITED_OVER_61_MONTHS".to_string());
    }

    if remaining == 0 {
        return Ok(PrecomputedRebateReport {
            method: input.method,
            total_months: input.total_months,
            elapsed_months: input.elapsed_months,
            remaining_months: 0,
            total_precomputed_interest_cents: input.total_precomputed_interest_cents,
            earned_interest_cents: input.total_precomputed_interest_cents,
            unearned_rebate_cents: 0,
            warnings,
        });
    }

    let rebate_cents = match input.method {
        PrecomputedRebateMethod::RuleOf78 => {
            let n = input.total_months as i128;
            let k = remaining as i128;
            let num = (input.total_precomputed_interest_cents as i128) * k * (k + 1);
            let den = n * (n + 1);
            i128_to_i64_checked(
                round_rational(num, den, input.rounding_mode),
                "unearnedRebateCents",
            )?
            .clamp(0, input.total_precomputed_interest_cents)
        }
        PrecomputedRebateMethod::Actuarial => {
            let rate_millionths = resolve_rate_millionths(input.annual_rate_bps, input.annual_rate_pct)?;
            let pmt = try_level_payment_cents_millionths(
                input.principal_cents,
                rate_millionths,
                input.total_months,
            )?;
            let mut bal = input.principal_cents as i128;
            let mut earned = 0i128;
            for _ in 0..input.elapsed_months {
                let int_num = bal * (rate_millionths as i128);
                let int_den = RATE_MILLIONTHS_DENOM * 12;
                let interest = round_rational(int_num, int_den, input.rounding_mode);
                let prin = (pmt as i128 - interest).clamp(0, bal);
                earned += interest;
                bal -= prin;
            }
            let earned_i64 = i128_to_i64_checked(earned, "earnedInterestCents")?;
            (input.total_precomputed_interest_cents - earned_i64)
                .clamp(0, input.total_precomputed_interest_cents)
        }
    };

    Ok(PrecomputedRebateReport {
        method: input.method,
        total_months: input.total_months,
        elapsed_months: input.elapsed_months,
        remaining_months: remaining,
        total_precomputed_interest_cents: input.total_precomputed_interest_cents,
        earned_interest_cents: input.total_precomputed_interest_cents - rebate_cents,
        unearned_rebate_cents: rebate_cents,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_m3_odd_days_placement_matches_ny_and_mn() {
        let base = |placement| PeriodInterestInput {
            start_date: "2027-01-10".into(),
            end_date: "2027-03-01".into(),
            principal_cents: 1_000_000,
            annual_rate_bps: 1_200,
            annual_rate_pct: None,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfUp,
            odd_days_placement: placement,
            ignore_leap_day: false,
            interest_compounding: InterestCompounding::None,
            due_day: None,
        };
        let ny = calculate_period_interest(&base(OddDaysPlacement::BeforeFullMonths)).unwrap();
        assert_eq!(ny.full_months, 1);
        assert_eq!(ny.odd_days, 22);
        assert_eq!(ny.interest_cents, 17_333); // $173.33

        let mn = calculate_period_interest(&base(OddDaysPlacement::AfterFullMonths)).unwrap();
        assert_eq!(mn.full_months, 1);
        assert_eq!(mn.odd_days, 19);
        assert_eq!(mn.interest_cents, 16_333); // $163.33
    }

    #[test]
    fn rule_d4_ignore_leap_day_drops_feb_29() {
        let with_leap = calculate_period_interest(&PeriodInterestInput {
            start_date: "2024-02-01".into(),
            end_date: "2024-03-01".into(),
            principal_cents: 36_500_000,
            annual_rate_bps: 1_000,
            annual_rate_pct: None,
            convention: DayCountConvention::Actual365,
            rounding_mode: RoundingMode::RoundHalfUp,
            odd_days_placement: OddDaysPlacement::Unified,
            ignore_leap_day: false,
            interest_compounding: InterestCompounding::None,
            due_day: None,
        })
        .unwrap();
        let no_leap = calculate_period_interest(&PeriodInterestInput {
            start_date: "2024-02-01".into(),
            end_date: "2024-03-01".into(),
            principal_cents: 36_500_000,
            annual_rate_bps: 1_000,
            annual_rate_pct: None,
            convention: DayCountConvention::Actual365,
            rounding_mode: RoundingMode::RoundHalfUp,
            odd_days_placement: OddDaysPlacement::Unified,
            ignore_leap_day: true,
            interest_compounding: InterestCompounding::None,
            due_day: None,
        })
        .unwrap();
        assert_eq!(with_leap.interest_cents, 290_000);
        assert_eq!(no_leap.leap_days_ignored, 1);
        assert_eq!(no_leap.interest_cents, 280_000);
    }

    #[test]
    fn semi_annual_and_monthly_compounding_match_closed_form() {
        let r = calculate_period_interest(&PeriodInterestInput {
            start_date: "2025-01-01".into(),
            end_date: "2026-01-01".into(),
            principal_cents: 1_000_000,
            annual_rate_bps: 1_000,
            annual_rate_pct: None,
            convention: DayCountConvention::Actual365,
            rounding_mode: RoundingMode::RoundHalfUp,
            odd_days_placement: OddDaysPlacement::Unified,
            ignore_leap_day: false,
            interest_compounding: InterestCompounding::SemiAnnual,
            due_day: None,
        })
        .unwrap();
        // (1 + 0.10/2)^2 - 1 = 0.1025 => $1,025.00
        assert_eq!(r.simple_interest_cents, 100_000);
        assert_eq!(r.interest_cents, 102_500);
        assert_eq!(r.compounding_delta_cents, 2_500);
        assert!((r.effective_annual_rate_pct - 10.25).abs() < 1e-4);
    }

    #[test]
    fn rule_e1_rule_of_78_warning_and_actuarial() {
        let short_78 = calculate_precomputed_rebate(&PrecomputedRebateInput {
            principal_cents: 1_000_000,
            total_precomputed_interest_cents: 78_000,
            total_months: 12,
            elapsed_months: 1,
            annual_rate_bps: 1_200,
            annual_rate_pct: None,
            method: PrecomputedRebateMethod::RuleOf78,
            rounding_mode: RoundingMode::RoundHalfUp,
        })
        .unwrap();
        assert_eq!(short_78.earned_interest_cents, 12_000);
        assert_eq!(short_78.unearned_rebate_cents, 66_000);
        assert!(short_78.warnings.is_empty());

        let long_78 = calculate_precomputed_rebate(&PrecomputedRebateInput {
            principal_cents: 1_000_000,
            total_precomputed_interest_cents: 100_000,
            total_months: 72,
            elapsed_months: 12,
            annual_rate_bps: 1_200,
            annual_rate_pct: None,
            method: PrecomputedRebateMethod::RuleOf78,
            rounding_mode: RoundingMode::RoundHalfUp,
        })
        .unwrap();
        assert_eq!(long_78.warnings, vec!["RULE_OF_78_PROHIBITED_OVER_61_MONTHS"]);

        let act = calculate_precomputed_rebate(&PrecomputedRebateInput {
            principal_cents: 1_000_000,
            total_precomputed_interest_cents: 66_185,
            total_months: 12,
            elapsed_months: 1,
            annual_rate_bps: 1_200,
            annual_rate_pct: None,
            method: PrecomputedRebateMethod::Actuarial,
            rounding_mode: RoundingMode::RoundHalfUp,
        })
        .unwrap();
        assert_eq!(act.earned_interest_cents, 10_000);
        assert_eq!(act.unearned_rebate_cents, 56_185);
    }

    #[test]
    fn rule_l1_delinquency_threshold_pct_bps_and_mutual_exclusion() {
        use crate::formal_proofs::certify_servicing_loan;
        use crate::servicing::{
            evaluate_servicing_loan, BillingModel, LateFeeCalcMode, ServicingDeposit,
            ServicingLateFeeCalculation, ServicingLateFeeRule, ServicingLoanInput,
        };

        let make_loan = |paid_cents: i64, thr_cents: i64, thr_pct_bps: Option<i64>| ServicingLoanInput {
            id: "l1-pct".into(),
            name: "L-1 90% rule".into(),
            start_date: "2027-01-01".into(),
            snapshot_date: "2027-03-01".into(),
            principal_cents: 1_200_000,
            annual_rate_bps: 0,
            term_months: 12,
            billing_model: BillingModel::Amortized,
            delinquency_threshold_cents: thr_cents,
            delinquency_threshold_pct_bps: thr_pct_bps,
            late_fee_rule: Some(ServicingLateFeeRule {
                grace_days: 10,
                calculation: ServicingLateFeeCalculation {
                    mode: LateFeeCalcMode::FlatCents,
                    flat_cents: Some(1_500),
                    rate_bps: None,
                    rate_pct: None,
                    min_cents: None,
                    max_cents: None,
                },
                apply_to_loan: true,
                anti_pyramiding: true,
                assess_while_suspended: false,
                assess_on_skipped: false,
                extend_grace_to_business_day: false,
                holiday_calendar: None,
                custom_holidays: Vec::new(),
                max_occurrences_per_period: 1,
            }),
            deposits: vec![ServicingDeposit {
                id: "p1".into(),
                effective_date: "2027-02-01".into(),
                amount_cents: paid_cents,
                ..Default::default()
            }],
            ..Default::default()
        };

        // $1,000.00 bill due 2027-02-01; paying $900.00 (90%) satisfies delinquency under 9000 bps.
        let satisfied = make_loan(90_000, 0, Some(9_000));
        let rep_ok = evaluate_servicing_loan(&satisfied).unwrap();
        assert_eq!(rep_ok.bills[0].total_due_cents, 100_000);
        assert_eq!(rep_ok.bills[0].remaining_due_cents, 10_000);
        assert_eq!(rep_ok.bills[0].days_past_due, 0);
        assert!(!rep_ok.highlights.is_past_due);
        assert!(rep_ok.late_fees.iter().all(|f| f.expected_fee_cents == 0));
        let cert = certify_servicing_loan(&satisfied).unwrap();
        assert_eq!(cert.status, "CERTIFIED");
        assert_eq!(cert.invariants.len(), 7);

        // Paying $899.99 (89.999%) leaves $100.01 unpaid -> past due + late fee assessed.
        let delinquent = make_loan(89_999, 0, Some(9_000));
        let rep_late = evaluate_servicing_loan(&delinquent).unwrap();
        assert!(rep_late.bills[0].days_past_due > 0);
        assert!(rep_late.highlights.is_past_due);
        assert!(rep_late.late_fees.iter().any(|f| f.expected_fee_cents == 1_500));

        // Mutual exclusion & bounds validation.
        assert!(evaluate_servicing_loan(&make_loan(90_000, 100, Some(9_000))).is_err());
        assert!(evaluate_servicing_loan(&make_loan(90_000, 0, Some(0))).is_err());
        assert!(evaluate_servicing_loan(&make_loan(90_000, 0, Some(10_001))).is_err());
    }
}
