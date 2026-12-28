//! Deterministic Daily Simple Interest (DSI) accrual & payment allocation engine.
//! Supports variable/stepped rate schedules, all 6 day-count conventions (including cross-year
//! ACTUAL/ACTUAL ISDA splits), early/late receipts, unpaid interest carry without silent
//! negative amortization, and zero-float i128 rational math.

use crate::calendar::{
    days_across_anchors, days_between_convention, days_between_convention_with_anchor,
    encode_us30_anchor, resolve_rate_millionths, try_interest_cents_exact, us30_period_clamps_31st,
    year_fraction_with_anchor, DayCountConvention, RATE_MILLIONTHS_DENOM,
};
use crate::date::{days_in_month, Ymd};
use crate::rounding::{round_rational, RoundingMode};
use crate::{checked_add_i64, checked_sub_i64, i128_to_i64_checked, MAX_MONETARY_CENTS};
use serde::{Deserialize, Serialize};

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

/// Rule for rounding fractional cents of accrued interest in `replay_dsi_loan` (#26).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DsiInterestRoundingRule {
    /// Round accrued interest at each payment and on `asOf` (default).
    #[default]
    PerPayment,
    /// Accumulate exact rational interest within each monthly billing period anchored to `dueDay`,
    /// booking `round(exact_since_due_date) - booked_since_due_date` at each payment and due date,
    /// resetting to zero on every billing due date.
    WithinBillingPeriod,
    /// Keep the exact fractional cent carried forward across payments whenever unpaid interest remains
    /// (`unpaid_interest_cents > 0`), rounding only once when interest is finally paid (#145 Missing #8).
    KeepFraction,
}

/// One hand-checkable interest accrual stretch (dates, days, principal, rate, convention, amount).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccrualStretchLine {
    pub from_date: String,
    pub to_date: String,
    pub days: i64,
    pub principal_cents: i64,
    pub annual_rate_bps: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annual_rate_pct: Option<f64>,
    pub convention: DayCountConvention,
    pub interest_cents: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DsiRateSegment {
    pub effective_date: String,
    #[serde(default)]
    pub annual_rate_bps: i64,
    /// Optional sub-basis-point percentage rate (e.g., `11.375` = `11.375%`). Overrides `annualRateBps` when set.
    #[serde(default)]
    pub annual_rate_pct: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DsiReceipt {
    pub id: String,
    pub date: String,
    pub amount_cents: i64,
    /// When true, applies the payment directly to principal while accrued interest continues carrying (#26).
    #[serde(default)]
    pub principal_only: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DsiInput {
    pub start_date: String,
    pub principal_cents: i64,
    #[serde(default)]
    pub annual_rate_bps: i64,
    /// Optional sub-basis-point percentage rate (e.g., `11.375` = `11.375%`). Overrides `annualRateBps` when set.
    #[serde(default)]
    pub annual_rate_pct: Option<f64>,
    pub convention: DayCountConvention,
    pub rounding_mode: RoundingMode,
    #[serde(default)]
    pub rate_changes: Vec<DsiRateSegment>,
    pub payments: Vec<DsiReceipt>,
    #[serde(default)]
    pub as_of: Option<String>,
    /// Named rule for fractional cents (`PER_PAYMENT` default, or `WITHIN_BILLING_PERIOD`, #26).
    #[serde(default)]
    pub interest_rounding_rule: DsiInterestRoundingRule,
    /// Optional monthly due day (1..=31) used by `WITHIN_BILLING_PERIOD` and `ACTUAL_ACTUAL_ICMA` (defaults to `startDate` day).
    #[serde(default)]
    pub due_day: Option<u8>,
    /// Optional first scheduled due date (`YYYY-MM-DD`, #62). Prevents spurious billing-period resets before the first bill (e.g. Jan 15 -> Feb 28).
    #[serde(default)]
    pub first_due_date: Option<String>,
    /// Optional explicit ordered list of billing due dates (`YYYY-MM-DD`, #62) for `WITHIN_BILLING_PERIOD` and moved-due-date `ACTUAL_ACTUAL_ICMA`.
    #[serde(default)]
    pub due_dates: Vec<String>,
    /// Optional per-period due-date overrides (`{ period, dueDate, reason? }`, #62), matching `ServicingLoanInput.dueDateOverrides`.
    #[serde(default)]
    pub due_date_overrides: Vec<crate::servicing::ServicingDueDateOverride>,
    /// Optional opening unpaid interest already owed as of `startDate` (mid-life onboarding, #35).
    #[serde(default)]
    pub opening_unpaid_interest_cents: i64,
}

impl Default for DsiInput {
    fn default() -> Self {
        Self {
            start_date: String::new(),
            principal_cents: 0,
            annual_rate_bps: 0,
            annual_rate_pct: None,
            convention: DayCountConvention::Actual365,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: Vec::new(),
            payments: Vec::new(),
            as_of: None,
            interest_rounding_rule: DsiInterestRoundingRule::PerPayment,
            due_day: None,
            first_due_date: None,
            due_dates: Vec::new(),
            due_date_overrides: Vec::new(),
            opening_unpaid_interest_cents: 0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DsiStep {
    pub id: String,
    pub date: String,
    pub days_elapsed: i64,
    pub opening_principal_cents: i64,
    pub opening_unpaid_interest_cents: i64,
    pub accrued_interest_cents: i64,
    pub payment_cents: i64,
    pub applied_interest_cents: i64,
    pub applied_principal_cents: i64,
    pub closing_unpaid_interest_cents: i64,
    pub closing_principal_cents: i64,
    pub effective_rate_bps: i64,
    pub shortfall_carried: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DsiReport {
    pub start_date: String,
    pub as_of: String,
    pub convention: DayCountConvention,
    pub rounding_mode: RoundingMode,
    pub total_accrued_interest_cents: i64,
    pub total_paid_interest_cents: i64,
    pub total_paid_principal_cents: i64,
    pub ending_unpaid_interest_cents: i64,
    pub ending_principal_cents: i64,
    pub payoff_as_of_cents: i64,
    pub steps: Vec<DsiStep>,
}

/// Normalize rate changes: stable-sort by date (last entry wins on same day) and strip no-op
/// entries whose rate equals the active rate immediately before that date so rounding stretches
/// are never split unnecessarily (prevents ±1¢ `round(a)+round(b) != round(a+b)` drift).
pub(crate) fn normalize_rate_changes(base_rate_m: i64, rates: &[(Ymd, i64)]) -> Vec<(Ymd, i64)> {
    let mut sorted: Vec<(Ymd, usize, i64)> = rates
        .iter()
        .enumerate()
        .map(|(i, &(d, r))| (d, i, r))
        .collect();
    sorted.sort_by_key(|&(d, i, _)| (d, i));
    let mut deduped: Vec<(Ymd, i64)> = Vec::with_capacity(sorted.len());
    for (d, _, r) in sorted {
        if let Some(last) = deduped.last_mut() {
            if last.0 == d {
                last.1 = r;
                continue;
            }
        }
        deduped.push((d, r));
    }
    let mut out: Vec<(Ymd, i64)> = Vec::with_capacity(deduped.len());
    let mut prev_r = base_rate_m;
    for (d, r) in deduped {
        if r != prev_r || (out.is_empty() && r != base_rate_m) {
            out.push((d, r));
            prev_r = r;
        }
    }
    out
}

/// Accrue exact interest over `[from, to)` honoring any mid-interval rate changes,
/// exact rate millionths (sub-basis-point rates), optional ICMA anchor day & frequency,
/// and optional accrual-stretch trace recording.
#[allow(clippy::too_many_arguments)]
pub(crate) fn accrue_across_rates_exact(
    principal_cents: i64,
    from: Ymd,
    to: Ymd,
    base_rate_millionths: i64,
    rate_changes_millionths: &[(Ymd, i64)],
    conv: DayCountConvention,
    mode: RoundingMode,
    anchor_day: Option<u8>,
    periods_per_year: u32,
    mut trace: Option<&mut Vec<AccrualStretchLine>>,
    note: Option<&str>,
) -> Result<(i64, i64), String> {
    if to <= from || principal_cents <= 0 {
        let rate_at_end = rate_changes_millionths
            .iter()
            .rev()
            .find(|(d, _)| *d <= to)
            .map(|(_, r)| *r)
            .unwrap_or(base_rate_millionths);
        return Ok((0, rate_at_end));
    }
    let mut cursor = from;
    let mut total_interest = 0i64;
    let mut active_rate = rate_changes_millionths
        .iter()
        .rev()
        .find(|(d, _)| *d <= from)
        .map(|(_, r)| *r)
        .unwrap_or(base_rate_millionths);

    let mut push_seg = |s: Ymd, e: Ymd, rate_m: i64, seg_int: i64| {
        if let Some(ref mut lines) = trace {
            let pct = if rate_m % 100 != 0 {
                Some((rate_m as f64) / 10_000.0)
            } else {
                None
            };
            lines.push(AccrualStretchLine {
                from_date: s.to_iso(),
                to_date: e.to_iso(),
                days: days_between_convention(s, e, conv),
                principal_cents,
                annual_rate_bps: (rate_m + 50) / 100,
                annual_rate_pct: pct,
                convention: conv,
                interest_cents: seg_int,
                note: note.map(|n| n.to_string()),
            });
        }
    };

    for &(rc_date, rc_rate) in rate_changes_millionths {
        if rc_date > cursor && rc_date < to {
            if rc_rate == active_rate {
                continue;
            }
            let seg = try_interest_cents_exact(
                principal_cents,
                active_rate,
                cursor,
                rc_date,
                conv,
                mode,
                anchor_day,
                periods_per_year,
            )?;
            push_seg(cursor, rc_date, active_rate, seg);
            total_interest = checked_add_i64(total_interest, seg, "accruedInterestCents")?;
            cursor = rc_date;
            active_rate = rc_rate;
        } else if rc_date <= cursor {
            active_rate = rc_rate;
        }
    }
    let tail = try_interest_cents_exact(
        principal_cents,
        active_rate,
        cursor,
        to,
        conv,
        mode,
        anchor_day,
        periods_per_year,
    )?;
    push_seg(cursor, to, active_rate, tail);
    total_interest = checked_add_i64(total_interest, tail, "accruedInterestCents")?;

    let end_rate = rate_changes_millionths
        .iter()
        .rev()
        .find(|(d, _)| *d <= to)
        .map(|(_, r)| *r)
        .unwrap_or(active_rate);
    Ok((total_interest, end_rate))
}

/// Exact rational fractional-cent carry across mid-period handoffs (`closingSnapshot` -> `opening`, #76).
/// Represents exact unrounded accrued cents `booked_cents + rem_num / rem_den` with `|rem_num| <= rem_den`,
/// `rem_den >= 1`, reduced by `gcd` so both integers fit well inside IEEE-754 safe integer bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DsiExactCarry {
    pub rem_num: i64,
    pub rem_den: i64,
    pub booked_cents: i64,
}

impl DsiExactCarry {
    pub(crate) fn from_exact_and_booked(exact_num: i128, exact_den: i128, booked_cents: i64) -> Option<Self> {
        if exact_den <= 0 {
            return None;
        }
        let booked_scaled = (booked_cents as i128).checked_mul(exact_den)?;
        let rem_n = exact_num.checked_sub(booked_scaled)?;
        let g = gcd_i128(rem_n, exact_den);
        let rn = rem_n / g;
        let rd = exact_den / g;
        let rem_num = i64::try_from(rn).ok()?;
        let rem_den = i64::try_from(rd).ok()?;
        if rem_den <= 0 {
            return None;
        }
        Some(Self {
            rem_num,
            rem_den,
            booked_cents,
        })
    }

    pub(crate) fn to_exact_rational(self) -> Option<(i128, i128)> {
        if self.rem_den <= 0 {
            return None;
        }
        let den = self.rem_den as i128;
        let num = (self.booked_cents as i128)
            .checked_mul(den)?
            .checked_add(self.rem_num as i128)?;
        Some((num, den))
    }

    /// Normalize carry to retain only the fractional cent remainder `rem_num / rem_den` (`booked_cents = 0`),
    /// used by `DsiInterestRoundingRule::KeepFraction` (#145 Missing #8).
    pub(crate) fn keep_fraction_only(self) -> Self {
        Self {
            rem_num: self.rem_num,
            rem_den: self.rem_den,
            booked_cents: 0,
        }
    }
}

/// Accrue exact interest over `[from, to)` honoring both mid-interval rate changes AND
/// per-period anchor-day transitions (`anchor_schedule: &[(effective_date, anchor_day)]`, #53, #71),
/// optionally folding an incoming exact rational carry from an interrupted stretch (`#76`) so
/// mid-month handoffs round ONCE across the combined stretch with 0¢ drift.
#[allow(clippy::too_many_arguments)]
pub(crate) fn accrue_across_rates_and_anchors_with_carry(
    principal_cents: i64,
    from: Ymd,
    to: Ymd,
    base_rate_millionths: i64,
    rate_changes_millionths: &[(Ymd, i64)],
    conv: DayCountConvention,
    mode: RoundingMode,
    default_anchor_day: Option<u8>,
    anchor_schedule: &[(Ymd, u8)],
    periods_per_year: u32,
    carry_in: Option<DsiExactCarry>,
    mut trace: Option<&mut Vec<AccrualStretchLine>>,
    note: Option<&str>,
) -> Result<(i64, i64, Option<DsiExactCarry>), String> {
    if to <= from || principal_cents <= 0 {
        let end_r = rate_changes_millionths
            .iter()
            .rev()
            .find(|(rd, _)| *rd <= to)
            .map(|(_, r)| *r)
            .unwrap_or(base_rate_millionths);
        return Ok((0, end_r, carry_in));
    }
    let uses_anchor = matches!(
        conv,
        DayCountConvention::ActualActualIcma
            | DayCountConvention::Thirty360
            | DayCountConvention::Thirty360Us
    );
    let anchor_at = |d: Ymd| -> Option<u8> {
        if !uses_anchor {
            return None;
        }
        anchor_schedule
            .iter()
            .rev()
            .find(|(ad, _)| *ad <= d)
            .map(|(_, day)| *day)
            .or(default_anchor_day)
    };
    let rate_at = |d: Ymd| -> i64 {
        rate_changes_millionths
            .iter()
            .rev()
            .find(|(rd, _)| *rd <= d)
            .map(|(_, r)| *r)
            .unwrap_or(base_rate_millionths)
    };

    // Outer splits: ONLY real rate changes (skip no-op entries matching the active rate to avoid ±1¢ split drift).
    let mut rate_cuts: Vec<Ymd> = Vec::new();
    let mut cur_r_scan = rate_at(from);
    let mut rc_sorted: Vec<(Ymd, usize, i64)> = rate_changes_millionths
        .iter()
        .enumerate()
        .filter(|(_, &(d, _))| d > from && d < to)
        .map(|(i, &(d, r))| (d, i, r))
        .collect();
    rc_sorted.sort_by_key(|&(d, i, _)| (d, i));
    let mut rc_dedup: Vec<(Ymd, i64)> = Vec::with_capacity(rc_sorted.len());
    for (d, _, r) in rc_sorted {
        if let Some(last) = rc_dedup.last_mut() {
            if last.0 == d {
                last.1 = r;
                continue;
            }
        }
        rc_dedup.push((d, r));
    }
    for (d, r) in rc_dedup {
        if r != cur_r_scan {
            rate_cuts.push(d);
            cur_r_scan = r;
        }
    }
    rate_cuts.push(to);

    let mut cur = from;
    let mut total_int = 0i64;
    let mut active_carry = carry_in;
    let mut last_carry: Option<DsiExactCarry> = None;

    for r_end in rate_cuts {
        if r_end <= cur {
            continue;
        }
        let active_rate = rate_at(cur);
        // Inner splits: anchor transitions strictly inside (cur, r_end) (only for anchor-using conventions)
        let mut anc_cuts: Vec<Ymd> = if uses_anchor && !anchor_schedule.is_empty() {
            let mut v: Vec<Ymd> = anchor_schedule
                .iter()
                .map(|&(d, _)| d)
                .filter(|&d| d > cur && d < r_end)
                .collect();
            v.sort();
            v.dedup();
            v
        } else {
            Vec::new()
        };
        anc_cuts.push(r_end);

        let mut sum_n: i128 = 0;
        let mut sum_d: i128 = 1;
        let mut seg_days: i64 = 0;
        let mut sub_cur = cur;
        for a_end in anc_cuts {
            if a_end <= sub_cur {
                continue;
            }
            let anc_here = anchor_at(sub_cur);
            let (yf_n, yf_d) = year_fraction_with_anchor(
                sub_cur,
                a_end,
                conv,
                anc_here,
                periods_per_year,
            );
            seg_days = seg_days.saturating_add(days_between_convention_with_anchor(
                sub_cur, a_end, conv, anc_here,
            ));
            let part_n = (principal_cents as i128)
                .checked_mul(active_rate as i128)
                .and_then(|v| v.checked_mul(yf_n))
                .ok_or_else(|| "Exact interest numerator overflow".to_string())?;
            let part_d = RATE_MILLIONTHS_DENOM
                .checked_mul(yf_d)
                .ok_or_else(|| "Exact interest denominator overflow".to_string())?;
            add_exact_fraction(&mut sum_n, &mut sum_d, part_n, part_d)?;
            sub_cur = a_end;
        }

        let (seg_int, seg_carry) = if let Some(c) = active_carry.take() {
            if let Some((prev_n, prev_d)) = c.to_exact_rational() {
                let mut comb_n = prev_n;
                let mut comb_d = prev_d;
                add_exact_fraction(&mut comb_n, &mut comb_d, sum_n, sum_d)?;
                let combined_rounded = i128_to_i64_checked(
                    round_rational(comb_n, comb_d, mode),
                    "carryCombinedInterestCents",
                )?;
                let delta = checked_sub_i64(combined_rounded, c.booked_cents, "carryDeltaInterestCents")?;
                let next_c = DsiExactCarry::from_exact_and_booked(comb_n, comb_d, combined_rounded);
                (delta, next_c)
            } else {
                let r = i128_to_i64_checked(round_rational(sum_n, sum_d, mode), "segInterestCents")?;
                (r, DsiExactCarry::from_exact_and_booked(sum_n, sum_d, r))
            }
        } else {
            let r = i128_to_i64_checked(round_rational(sum_n, sum_d, mode), "segInterestCents")?;
            (r, DsiExactCarry::from_exact_and_booked(sum_n, sum_d, r))
        };

        if let Some(ref mut lines) = trace {
            lines.push(AccrualStretchLine {
                from_date: cur.to_iso(),
                to_date: r_end.to_iso(),
                days: seg_days,
                principal_cents,
                annual_rate_bps: (active_rate + 50) / 100,
                annual_rate_pct: Some((active_rate as f64) / 10_000.0),
                convention: conv,
                interest_cents: seg_int,
                note: note.map(|s| s.to_string()),
            });
        }
        total_int = checked_add_i64(total_int, seg_int, "anchorSegmentInterestCents")?;
        last_carry = seg_carry;
        cur = r_end;
    }
    Ok((total_int, rate_at(to), last_carry))
}

/// Accrue exact interest over `[from, to)` honoring both mid-interval rate changes AND
/// per-period anchor-day transitions (`anchor_schedule: &[(effective_date, anchor_day)]`, #53, #71).
///
/// Issue #71: Day-count conventions that do not depend on a due-day anchor (`ACTUAL_365`,
/// `ACTUAL_360`, `ACTUAL_ACTUAL`, `THIRTY_ACTUAL`) never split on anchor transitions.
/// Conventions that do use an anchor (`ACTUAL_ACTUAL_ICMA`, `THIRTY_360`, `THIRTY_360_US`)
/// sum exact rational year fractions across anchor transitions within each constant-rate span
/// and round ONCE per rate segment (never introducing 1¢ split-rounding drift on due-date moves).
#[allow(clippy::too_many_arguments)]
pub(crate) fn accrue_across_rates_and_anchors(
    principal_cents: i64,
    from: Ymd,
    to: Ymd,
    base_rate_millionths: i64,
    rate_changes_millionths: &[(Ymd, i64)],
    conv: DayCountConvention,
    mode: RoundingMode,
    default_anchor_day: Option<u8>,
    anchor_schedule: &[(Ymd, u8)],
    periods_per_year: u32,
    trace: Option<&mut Vec<AccrualStretchLine>>,
    note: Option<&str>,
) -> Result<(i64, i64), String> {
    let (total_int, end_rate, _) = accrue_across_rates_and_anchors_with_carry(
        principal_cents,
        from,
        to,
        base_rate_millionths,
        rate_changes_millionths,
        conv,
        mode,
        default_anchor_day,
        anchor_schedule,
        periods_per_year,
        None,
        trace,
        note,
    )?;
    Ok((total_int, end_rate))
}

/// Accrue exact interest over `[from, to)` honoring any mid-interval rate changes (integer bps wrapper).
#[allow(dead_code)]
pub(crate) fn accrue_across_rates(
    principal_cents: i64,
    from: Ymd,
    to: Ymd,
    base_rate_bps: i64,
    rate_changes: &[(Ymd, i64)],
    conv: DayCountConvention,
    mode: RoundingMode,
) -> Result<(i64, i64), String> {
    let rc_m: Vec<(Ymd, i64)> = rate_changes.iter().map(|&(d, r)| (d, r * 100)).collect();
    let (int_c, end_m) = accrue_across_rates_exact(
        principal_cents,
        from,
        to,
        base_rate_bps * 100,
        &rc_m,
        conv,
        mode,
        None,
        12,
        None,
        None,
    )?;
    Ok((int_c, end_m / 100))
}

fn next_due_date_after(d: Ymd, due_day: u8) -> Option<Ymd> {
    let this_month_due = Ymd::new(d.year, d.month, due_day.min(days_in_month(d.year, d.month)))?;
    if this_month_due > d {
        return Some(this_month_due);
    }
    let total = d.year.checked_mul(12)?.checked_add(d.month as i32)?;
    let ny = total.div_euclid(12);
    if !(1..=9999).contains(&ny) {
        return None;
    }
    let nm = (total.rem_euclid(12) + 1) as u8;
    Ymd::new(ny, nm, due_day.min(days_in_month(ny, nm)))
}

fn add_exact_fraction(num: &mut i128, den: &mut i128, add_n: i128, add_d: i128) -> Result<(), String> {
    if add_n == 0 {
        return Ok(());
    }
    let g1 = gcd_i128(*den, add_d);
    let d1 = *den / g1;
    let d2 = add_d / g1;
    let new_n = num
        .checked_mul(d2)
        .and_then(|a| add_n.checked_mul(d1).and_then(|b| a.checked_add(b)))
        .ok_or_else(|| "WithinBillingPeriod exact interest numerator overflow".to_string())?;
    let new_d = (*den)
        .checked_mul(d2)
        .ok_or_else(|| "WithinBillingPeriod exact interest denominator overflow".to_string())?;
    let g2 = gcd_i128(new_n, new_d);
    *num = new_n / g2;
    *den = new_d / g2;
    Ok(())
}

/// Running exact rational accumulator for `DsiInterestRoundingRule::WithinBillingPeriod` (#26, #62).
#[derive(Clone, Debug)]
pub(crate) struct WithinBillingPeriodAccrual {
    pub exact_num: i128,
    pub exact_den: i128,
    pub booked_cents: i64,
}

impl WithinBillingPeriodAccrual {
    pub(crate) fn new() -> Self {
        Self {
            exact_num: 0,
            exact_den: 1,
            booked_cents: 0,
        }
    }

    pub(crate) fn to_carry(&self) -> Option<DsiExactCarry> {
        if self.exact_num == 0 && self.booked_cents == 0 {
            return None;
        }
        DsiExactCarry::from_exact_and_booked(self.exact_num, self.exact_den, self.booked_cents)
    }

    pub(crate) fn from_carry(c: DsiExactCarry) -> Self {
        if let Some((num, den)) = c.to_exact_rational() {
            Self {
                exact_num: num,
                exact_den: den,
                booked_cents: c.booked_cents,
            }
        } else {
            Self::new()
        }
    }
}

pub(crate) type ResolvedDsiDueDates = (Vec<Ymd>, Vec<(Ymd, u8)>);

/// Build the exact billing due-date list and per-period anchor schedule from `dueDay`,
/// `firstDueDate`, `dueDates`, and `dueDateOverrides` (#62).
/// Returns `(vec![], vec![])` when only the legacy short-form `dueDay` is used.
pub(crate) fn resolve_dsi_due_dates(
    start: Ymd,
    horizon: Ymd,
    due_day_opt: Option<u8>,
    first_due_date_opt: Option<&str>,
    explicit_due_dates: &[String],
    due_date_overrides: &[crate::servicing::ServicingDueDateOverride],
) -> Result<ResolvedDsiDueDates, String> {
    let first_due_parsed = match first_due_date_opt {
        Some(s) if !s.trim().is_empty() => {
            let d = Ymd::parse(s).ok_or_else(|| format!("Invalid firstDueDate: {}", s))?;
            if d <= start {
                return Err(format!("firstDueDate ({}) must be after startDate ({})", d, start));
            }
            Some(d)
        }
        _ => None,
    };

    if explicit_due_dates.is_empty() && first_due_parsed.is_none() && due_date_overrides.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }

    let mut out: Vec<Ymd> = Vec::new();
    let mut anchors: Vec<(Ymd, u8)> = Vec::new();

    if !explicit_due_dates.is_empty() {
        let mut prev = start;
        let mut cur_anchor = due_day_opt.unwrap_or(start.day);
        for raw in explicit_due_dates {
            let d = Ymd::parse(raw).ok_or_else(|| format!("Invalid dueDates entry: {}", raw))?;
            if d <= prev {
                return Err(format!(
                    "dueDates must be strictly increasing and after startDate: {} <= {}",
                    d, prev
                ));
            }
            if out.is_empty() && due_day_opt.is_none() {
                cur_anchor = d.day;
                anchors.push((start, cur_anchor));
            } else if d.day != cur_anchor.min(days_in_month(d.year, d.month)) {
                cur_anchor = d.day;
                anchors.push((d, cur_anchor));
            }
            out.push(d);
            prev = d;
        }
        while let Some(&last) = out.last() {
            if last >= horizon {
                break;
            }
            let next = last
                .try_add_months(1, Some(cur_anchor))
                .ok_or_else(|| "Extrapolated due date out of range".to_string())?;
            if next <= last {
                break;
            }
            out.push(next);
        }
        return Ok((out, anchors));
    }

    let mut ov_map = std::collections::BTreeMap::<u32, Ymd>::new();
    let mut max_ov_period = 0u32;
    for ov in due_date_overrides {
        if ov.period == 0 {
            return Err("dueDateOverrides period must be >= 1".into());
        }
        let d = Ymd::parse(&ov.due_date)
            .ok_or_else(|| format!("Invalid dueDateOverrides date for period {}: {}", ov.period, ov.due_date))?;
        ov_map.insert(ov.period, d);
        max_ov_period = max_ov_period.max(ov.period);
    }

    let mut cur_anchor = due_day_opt.unwrap_or_else(|| {
        first_due_parsed
            .or_else(|| ov_map.get(&1).copied())
            .map(|d| d.day)
            .unwrap_or(start.day)
    });
    let d1 = if let Some(fd) = first_due_parsed {
        fd
    } else if let Some(&ov1) = ov_map.get(&1) {
        if ov1 <= start {
            return Err(format!("dueDateOverrides period 1 ({}) must be after startDate ({})", ov1, start));
        }
        ov1
    } else {
        start
            .try_add_months(1, Some(cur_anchor))
            .ok_or_else(|| "First due date out of range".to_string())?
    };
    if d1 <= start {
        return Err(format!("First due date ({}) must be after startDate ({})", d1, start));
    }
    if due_day_opt.is_none() {
        cur_anchor = d1.day;
    }
    anchors.push((start, cur_anchor));
    out.push(d1);

    let mut period = 2u32;
    while period <= 1200 {
        let prev = *out.last().unwrap();
        if prev >= horizon && period > max_ov_period {
            break;
        }
        let next = if let Some(&ov_d) = ov_map.get(&period) {
            if ov_d <= prev {
                return Err(format!(
                    "dueDateOverrides period {} ({}) must be after previous due date ({})",
                    period, ov_d, prev
                ));
            }
            if ov_d.day != cur_anchor {
                cur_anchor = ov_d.day;
                anchors.push((ov_d, cur_anchor));
            }
            ov_d
        } else {
            prev.try_add_months(1, Some(cur_anchor))
                .ok_or_else(|| "Due date schedule out of range".to_string())?
        };
        if next <= prev {
            break;
        }
        out.push(next);
        period += 1;
    }
    Ok((out, anchors))
}

/// Accrue exact interest over `[from, to)` under `WITHIN_BILLING_PERIOD` rounding (#26, #62):
/// exact rational interest accumulates between scheduled due dates, only the running period total
/// is rounded at each payment/snapshot (`delta = round(exact) - booked`), and the accumulator
/// resets to zero on every real billing due date in `due_dates` (or monthly on `default_anchor_day`
/// when `due_dates` is empty).
#[allow(clippy::too_many_arguments)]
pub(crate) fn accrue_within_billing_period(
    prin: i64,
    from: Ymd,
    to: Ymd,
    base_rate_m: i64,
    rates: &[(Ymd, i64)],
    conv: DayCountConvention,
    mode: RoundingMode,
    default_anchor_day: u8,
    anchor_schedule: &[(Ymd, u8)],
    periods_per_year: u32,
    due_dates: &[Ymd],
    state: &mut WithinBillingPeriodAccrual,
    mut trace: Option<&mut Vec<AccrualStretchLine>>,
    note: Option<&str>,
) -> Result<(i64, i64), String> {
    let end_rate_m = rates
        .iter()
        .rev()
        .find(|(d, _)| *d <= to)
        .map(|(_, r)| *r)
        .unwrap_or(base_rate_m);
    if to <= from {
        return Ok((0, end_rate_m));
    }

    let anchor_at = |d: Ymd| -> u8 {
        anchor_schedule
            .iter()
            .rev()
            .find(|(ad, _)| *ad <= d)
            .map(|(_, day)| *day)
            .unwrap_or(default_anchor_day)
    };

    // Collect all split points in (from, to]: billing due dates + rate changes + anchor changes + `to`
    let mut splits: Vec<(Ymd, bool)> = Vec::new();
    if due_dates.is_empty() {
        let clean_default = default_anchor_day & 0x3F;
        let mut cursor_due = from;
        while let Some(nd) = next_due_date_after(cursor_due, clean_default) {
            if nd > to {
                break;
            }
            splits.push((nd, true));
            cursor_due = nd;
        }
    } else {
        for &dd in due_dates {
            if dd > from && dd <= to {
                splits.push((dd, true));
            }
        }
        if let Some(&last_dd) = due_dates.last() {
            if to > last_dd {
                let d = anchor_at(last_dd) & 0x3F;
                let tail_anchor = if d == 0 { default_anchor_day & 0x3F } else { d };
                let mut cursor_due = last_dd.max(from);
                while let Some(nd) = next_due_date_after(cursor_due, tail_anchor) {
                    if nd > to {
                        break;
                    }
                    if nd > from {
                        splits.push((nd, true));
                    }
                    cursor_due = nd;
                }
            }
        }
    }
    for &(rc_d, _) in rates {
        if rc_d > from && rc_d < to {
            splits.push((rc_d, false));
        }
    }
    for &(ad, _) in anchor_schedule {
        if ad > from && ad < to {
            splits.push((ad, false));
        }
    }
    splits.push((to, false));
    splits.sort_by_key(|(d, is_due)| (*d, !*is_due));

    let mut merged: Vec<(Ymd, bool)> = Vec::new();
    for (d, is_due) in splits {
        if let Some(last) = merged.last_mut() {
            if last.0 == d {
                last.1 = last.1 || is_due;
                continue;
            }
        }
        merged.push((d, is_due));
    }

    let mut step_accrued = 0i64;
    let mut cur = from;
    let mut book_from = from;
    let mut book_days = 0i64;
    for (seg_end, is_due) in merged {
        let active_m = rates
            .iter()
            .rev()
            .find(|(d, _)| *d <= cur)
            .map(|(_, r)| *r)
            .unwrap_or(base_rate_m);
        if seg_end > cur && prin > 0 {
            let anc = anchor_at(cur);
            let (yf_n, yf_d) = year_fraction_with_anchor(cur, seg_end, conv, Some(anc), periods_per_year);
            book_days = book_days.saturating_add(days_between_convention_with_anchor(
                cur, seg_end, conv, Some(anc),
            ));
            let seg_n = (prin as i128)
                .checked_mul(active_m as i128)
                .and_then(|v| v.checked_mul(yf_n))
                .ok_or_else(|| "WithinBillingPeriod interest numerator overflow".to_string())?;
            let seg_d = RATE_MILLIONTHS_DENOM
                .checked_mul(yf_d)
                .ok_or_else(|| "WithinBillingPeriod interest denominator overflow".to_string())?;
            add_exact_fraction(&mut state.exact_num, &mut state.exact_den, seg_n, seg_d)?;
        }
        if is_due || seg_end == to {
            let target = i128_to_i64_checked(
                round_rational(state.exact_num, state.exact_den, mode),
                "withinBillingPeriodInterestCents",
            )?;
            let delta = checked_sub_i64(target, state.booked_cents, "withinBillingPeriodDeltaCents")?;
            step_accrued = checked_add_i64(step_accrued, delta, "accruedInterestCents")?;
            if let Some(ref mut lines) = trace {
                if seg_end > book_from && prin > 0 {
                    lines.push(AccrualStretchLine {
                        from_date: book_from.to_iso(),
                        to_date: seg_end.to_iso(),
                        days: book_days,
                        principal_cents: prin,
                        annual_rate_bps: (active_m + 50) / 100,
                        annual_rate_pct: Some((active_m as f64) / 10_000.0),
                        convention: conv,
                        interest_cents: delta,
                        note: note.map(|s| s.to_string()),
                    });
                }
            }
            if is_due {
                state.exact_num = 0;
                state.exact_den = 1;
                state.booked_cents = 0;
            } else {
                state.booked_cents = target;
            }
            book_from = seg_end;
            book_days = 0;
        }
        cur = seg_end;
    }
    Ok((step_accrued, end_rate_m))
}

/// Encode `THIRTY_360_US` anchor schedule so period 1 governs `clamp_31st` from `start.day`
/// while subsequent periods govern `clamp_31st` from their own due day (#166).
pub(crate) fn encode_us30_anchor_schedule(
    start: Ymd,
    due_day_opt: Option<u8>,
    resolved_due_dates: &[Ymd],
    raw_anchors: &[(Ymd, u8)],
) -> (Option<u8>, Vec<(Ymd, u8)>) {
    let first_day = raw_anchors
        .first()
        .filter(|&&(d, _)| d == start)
        .map(|&(_, a)| a)
        .or(due_day_opt)
        .unwrap_or(0);
    let p1_clamp = us30_period_clamps_31st(start, resolved_due_dates.first().copied(), first_day);
    if raw_anchors.is_empty() {
        let feb = due_day_opt.unwrap_or(0);
        let p1_code = encode_us30_anchor(feb, p1_clamp);
        let mut sched = vec![(start, p1_code)];
        if let Some(dd) = due_day_opt {
            if (dd >= 30) != p1_clamp {
                let d1_opt = resolved_due_dates
                    .first()
                    .copied()
                    .or_else(|| start.try_add_months(1, Some(dd)));
                if let Some(d1) = d1_opt {
                    if d1 > start {
                        sched.push((d1, encode_us30_anchor(dd, dd >= 30)));
                    }
                }
            }
        }
        return (Some(p1_code), sched);
    }
    let mut sched: Vec<(Ymd, u8)> = Vec::with_capacity(raw_anchors.len() + 1);
    for (idx, &(d, a)) in raw_anchors.iter().enumerate() {
        let clamp = if idx == 0 && d == start {
            p1_clamp
        } else {
            a >= 30
        };
        sched.push((d, encode_us30_anchor(a, clamp)));
        if idx == 0 && d == start && (a >= 30) != p1_clamp {
            if let Some(&d1) = resolved_due_dates.first() {
                let has_early_override = raw_anchors.get(1).is_some_and(|&(nd, _)| nd <= d1);
                if d1 > start && !has_early_override {
                    sched.push((d1, encode_us30_anchor(a, a >= 30)));
                }
            }
        }
    }
    let first_code = sched[0].1;
    (Some(first_code), sched)
}

/// Replay a Daily Simple Interest (DSI) loan chronologically.
/// Guarantees zero silent negative amortization: unpaid interest carries in its own bucket
/// (`closing_unpaid_interest_cents`) and never inflates principal.
pub fn replay_dsi_loan(input: &DsiInput) -> Result<DsiReport, String> {
    let start = Ymd::parse(&input.start_date)
        .ok_or_else(|| format!("Invalid startDate: {}", input.start_date))?;
    if !(1..=MAX_MONETARY_CENTS).contains(&input.principal_cents) {
        return Err(format!("principalCents must be 1..{}", MAX_MONETARY_CENTS));
    }
    if !(0..=MAX_MONETARY_CENTS).contains(&input.opening_unpaid_interest_cents) {
        return Err(format!("openingUnpaidInterestCents must be 0..{}", MAX_MONETARY_CENTS));
    }
    let base_rate_m = resolve_rate_millionths(input.annual_rate_bps, input.annual_rate_pct)?;
    let due_day = input.due_day.unwrap_or(start.day);
    if !(1..=31).contains(&due_day) {
        return Err("dueDay must be 1..=31".into());
    }

    let mut rates: Vec<(Ymd, i64)> = Vec::with_capacity(input.rate_changes.len());
    for rc in &input.rate_changes {
        let d = Ymd::parse(&rc.effective_date)
            .ok_or_else(|| format!("Invalid rate change date: {}", rc.effective_date))?;
        let rm = resolve_rate_millionths(rc.annual_rate_bps, rc.annual_rate_pct)?;
        rates.push((d, rm));
    }
    rates = normalize_rate_changes(base_rate_m, &rates);

    let mut payments: Vec<(Ymd, usize, &DsiReceipt)> = Vec::with_capacity(input.payments.len());
    for (idx, p) in input.payments.iter().enumerate() {
        let d = Ymd::parse(&p.date).ok_or_else(|| format!("Invalid payment date for {}", p.id))?;
        if d < start {
            return Err(format!("Payment {} ({}) is before startDate {}", p.id, p.date, start));
        }
        if !(1..=MAX_MONETARY_CENTS).contains(&p.amount_cents) {
            return Err(format!(
                "Payment {} amount must be 1..{}",
                p.id, MAX_MONETARY_CENTS
            ));
        }
        payments.push((d, idx, p));
    }
    payments.sort_by_key(|(d, idx, _)| (*d, *idx));

    let last_pay_date = payments.last().map(|(d, _, _)| *d).unwrap_or(start);
    let as_of = match &input.as_of {
        Some(s) if !s.trim().is_empty() => {
            let parsed = Ymd::parse(s).ok_or_else(|| format!("Invalid asOf date: {}", s))?;
            if parsed < last_pay_date {
                return Err(format!("asOf ({}) cannot precede last payment ({})", parsed, last_pay_date));
            }
            parsed
        }
        _ => last_pay_date,
    };

    let (resolved_due_dates, raw_anchor_schedule) = resolve_dsi_due_dates(
        start,
        as_of,
        input.due_day,
        input.first_due_date.as_deref(),
        &input.due_dates,
        &input.due_date_overrides,
    )?;
    let (us30_default_anchor, anchor_schedule) = if input.convention == DayCountConvention::Thirty360Us {
        encode_us30_anchor_schedule(start, input.due_day, &resolved_due_dates, &raw_anchor_schedule)
    } else {
        (None, raw_anchor_schedule)
    };
    let eff_anchor_for_conv = if input.convention == DayCountConvention::Thirty360Us {
        us30_default_anchor
    } else if input.convention == DayCountConvention::ActualActualIcma {
        Some(due_day)
    } else {
        input.due_day
    };
    let wbp_anchor_day = if input.convention == DayCountConvention::Thirty360Us {
        us30_default_anchor.unwrap_or(due_day)
    } else {
        due_day
    };

    let mut principal = input.principal_cents;
    let mut unpaid_interest = input.opening_unpaid_interest_cents;
    let mut last_date = start;
    let mut wbp_state = WithinBillingPeriodAccrual::new();
    let mut keep_carry: Option<DsiExactCarry> = None;

    let accrue_span = |prin: i64,
                       from: Ymd,
                       to: Ymd,
                       wbp: &mut WithinBillingPeriodAccrual,
                       kc: &mut Option<DsiExactCarry>|
     -> Result<(i64, i64), String> {
        if input.interest_rounding_rule == DsiInterestRoundingRule::PerPayment {
            let (acc, end_m) = accrue_across_rates_and_anchors(
                prin,
                from,
                to,
                base_rate_m,
                &rates,
                input.convention,
                input.rounding_mode,
                eff_anchor_for_conv,
                &anchor_schedule,
                12,
                None,
                None,
            )?;
            return Ok((acc, (end_m + 50) / 100));
        }
        if input.interest_rounding_rule == DsiInterestRoundingRule::KeepFraction {
            let (acc, end_m, next_c) = accrue_across_rates_and_anchors_with_carry(
                prin,
                from,
                to,
                base_rate_m,
                &rates,
                input.convention,
                input.rounding_mode,
                eff_anchor_for_conv,
                &anchor_schedule,
                12,
                kc.take(),
                None,
                None,
            )?;
            *kc = next_c.map(DsiExactCarry::keep_fraction_only);
            return Ok((acc, (end_m + 50) / 100));
        }

        let (step_accrued, end_rate_m) = accrue_within_billing_period(
            prin,
            from,
            to,
            base_rate_m,
            &rates,
            input.convention,
            input.rounding_mode,
            wbp_anchor_day,
            &anchor_schedule,
            12,
            &resolved_due_dates,
            wbp,
            None,
            None,
        )?;
        Ok((step_accrued, (end_rate_m + 50) / 100))
    };

    let mut total_accrued_interest = 0i64;
    let mut total_paid_interest = 0i64;
    let mut total_paid_principal = 0i64;
    let mut steps = Vec::with_capacity(payments.len());

    for (pay_date, _, p) in payments {
        let opening_principal = principal;
        let opening_unpaid = unpaid_interest;
        let days_elapsed = days_across_anchors(
            last_date,
            pay_date,
            input.convention,
            eff_anchor_for_conv,
            &anchor_schedule,
        );
        let (accrued, eff_rate) = accrue_span(principal, last_date, pay_date, &mut wbp_state, &mut keep_carry)?;
        total_accrued_interest = checked_add_i64(total_accrued_interest, accrued, "totalAccruedInterestCents")?;
        let interest_due = checked_add_i64(unpaid_interest, accrued, "interestDueCents")?;

        let (applied_interest, applied_principal) = if p.principal_only {
            unpaid_interest = interest_due;
            let ap = p.amount_cents.min(principal);
            principal -= ap;
            (0i64, ap)
        } else {
            let ai = p.amount_cents.min(interest_due);
            let rem = p.amount_cents - ai;
            unpaid_interest = interest_due - ai;
            let ap = rem.min(principal);
            principal -= ap;
            (ai, ap)
        };
        if input.interest_rounding_rule == DsiInterestRoundingRule::KeepFraction && unpaid_interest <= 0 {
            keep_carry = None;
        }

        total_paid_interest = checked_add_i64(total_paid_interest, applied_interest, "totalPaidInterestCents")?;
        total_paid_principal = checked_add_i64(total_paid_principal, applied_principal, "totalPaidPrincipalCents")?;
        last_date = pay_date;

        steps.push(DsiStep {
            id: p.id.clone(),
            date: pay_date.to_iso(),
            days_elapsed,
            opening_principal_cents: opening_principal,
            opening_unpaid_interest_cents: opening_unpaid,
            accrued_interest_cents: accrued,
            payment_cents: p.amount_cents,
            applied_interest_cents: applied_interest,
            applied_principal_cents: applied_principal,
            closing_unpaid_interest_cents: unpaid_interest,
            closing_principal_cents: principal,
            effective_rate_bps: eff_rate,
            shortfall_carried: unpaid_interest > 0,
        });
    }

    // Accrue trailing interest from last payment to `as_of` if `as_of > last_date`
    let mut trailing_interest = 0i64;
    if as_of > last_date && principal > 0 {
        let (accrued, _) = accrue_span(principal, last_date, as_of, &mut wbp_state, &mut keep_carry)?;
        trailing_interest = accrued;
        total_accrued_interest = checked_add_i64(total_accrued_interest, accrued, "totalAccruedInterestCents")?;
    }

    let ending_unpaid = checked_add_i64(unpaid_interest, trailing_interest, "endingUnpaidInterestCents")?;
    let payoff_as_of_cents = checked_add_i64(principal, ending_unpaid, "payoffAsOfCents")?;
    Ok(DsiReport {
        start_date: start.to_iso(),
        as_of: as_of.to_iso(),
        convention: input.convention,
        rounding_mode: input.rounding_mode,
        total_accrued_interest_cents: total_accrued_interest,
        total_paid_interest_cents: total_paid_interest,
        total_paid_principal_cents: total_paid_principal,
        ending_unpaid_interest_cents: ending_unpaid,
        ending_principal_cents: principal,
        payoff_as_of_cents,
        steps,
    })
}

// ---------------------------------------------------------------------------
// Three-View DSI Re-Amortization
// View 1: Standard/Original Amortization
// View 2: DSI Actual View (Historical)
// View 3: DSI Re-Amortized View (Historical + Delinquent Carry + Re-projected Future)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DsiReamortInput {
    pub start_date: String,
    pub as_of_date: String,
    pub principal_cents: i64,
    #[serde(default)]
    pub annual_rate_bps: i64,
    /// Optional exact annual interest rate as a percentage (e.g. `11.987`, overrides `annualRateBps`, #104).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annual_rate_pct: Option<f64>,
    pub term_months: u32,
    pub convention: DayCountConvention,
    pub rounding_mode: RoundingMode,
    #[serde(default)]
    pub rate_changes: Vec<DsiRateSegment>,
    #[serde(default)]
    pub payments: Vec<DsiReceipt>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DsiThreeViewRow {
    pub term: u32,
    pub period_start: String,
    pub due_date: String,
    // View 1: Original scheduled amortization
    pub orig_start_balance_cents: i64,
    pub orig_interest_cents: i64,
    pub orig_principal_cents: i64,
    pub orig_payment_cents: i64,
    pub orig_end_balance_cents: i64,
    // View 2: Actual DSI history (None if no payment applied to this term)
    pub actual_start_balance_cents: Option<i64>,
    pub actual_interest_cents: Option<i64>,
    pub actual_principal_cents: Option<i64>,
    pub actual_end_balance_cents: Option<i64>,
    pub actual_dsi_days: Option<i64>,
    pub last_payment_date: Option<String>,
    // View 3: DSI Re-amortized view
    pub re_amortized_start_balance_cents: i64,
    pub re_amortized_interest_cents: i64,
    pub re_amortized_principal_cents: i64,
    pub re_amortized_total_payment_cents: i64,
    pub re_amortized_end_balance_cents: i64,
    pub re_amortized_dsi_days: i64,
    pub re_amortized_per_diem_micro_cents: i64,
    pub is_current_active_term: bool,
    pub is_delinquent: bool,
    /// PAID | PARTIAL | DELINQUENT | CURRENT | FUTURE
    pub term_status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DsiReamortReport {
    pub start_date: String,
    pub as_of_date: String,
    pub convention: DayCountConvention,
    pub rounding_mode: RoundingMode,
    pub current_active_term: Option<u32>,
    pub delinquent_term_count: usize,
    pub paid_term_count: usize,
    pub ending_unpaid_interest_cents: i64,
    pub original_total_interest_cents: i64,
    pub re_amortized_total_interest_cents: i64,
    pub interest_delta_cents: i64,
    pub rows: Vec<DsiThreeViewRow>,
}

/// Evaluate all three DSI amortization views (Original, DSI Actual, DSI Re-Amortized).
pub fn evaluate_dsi_three_view(input: &DsiReamortInput) -> Result<DsiReamortReport, String> {
    let start = Ymd::parse(&input.start_date)
        .ok_or_else(|| format!("Invalid startDate: {}", input.start_date))?;
    let as_of = Ymd::parse(&input.as_of_date)
        .ok_or_else(|| format!("Invalid asOfDate: {}", input.as_of_date))?;
    if !(1..=MAX_MONETARY_CENTS).contains(&input.principal_cents) {
        return Err(format!("principalCents must be 1..{}", MAX_MONETARY_CENTS));
    }
    let base_rate_m = resolve_rate_millionths(input.annual_rate_bps, input.annual_rate_pct)?;
    if input.term_months == 0 || input.term_months > 360 {
        return Err("termMonths must be 1..360".into());
    }

    let mut rates_m: Vec<(Ymd, i64)> = Vec::new();
    for rc in &input.rate_changes {
        let d = Ymd::parse(&rc.effective_date)
            .ok_or_else(|| format!("Invalid rate change date: {}", rc.effective_date))?;
        let rm = resolve_rate_millionths(rc.annual_rate_bps, rc.annual_rate_pct)?;
        rates_m.push((d, rm));
    }
    rates_m = normalize_rate_changes(base_rate_m, &rates_m);

    let mut receipts: Vec<(Ymd, usize, &DsiReceipt)> = Vec::new();
    for (idx, p) in input.payments.iter().enumerate() {
        let d = Ymd::parse(&p.date).ok_or_else(|| format!("Invalid payment date for {}", p.id))?;
        if d < start {
            return Err(format!("Payment {} precedes startDate", p.id));
        }
        if !(1..=MAX_MONETARY_CENTS).contains(&p.amount_cents) {
            return Err(format!(
                "Payment {} amount must be 1..{}",
                p.id, MAX_MONETARY_CENTS
            ));
        }
        if d <= as_of {
            receipts.push((d, idx, p));
        }
    }
    receipts.sort_by_key(|(d, idx, _)| (*d, *idx));

    // Build period boundaries
    let mut periods: Vec<(u32, Ymd, Ymd)> = Vec::with_capacity(input.term_months as usize);
    let mut ps = start;
    for t in 1..=input.term_months {
        let due = start
            .try_add_months(t as i32, Some(start.day))
            .filter(|d| (0..=9999).contains(&d.year))
            .ok_or_else(|| format!("Schedule due date at term {} exceeds supported 4-digit ISO year range 0000..=9999", t))?;
        periods.push((t, ps, due));
        ps = due;
    }

    // Identify current active term based on as_of date
    let current_active_term: Option<u32> = if as_of < start {
        None
    } else if as_of > periods.last().unwrap().2 {
        Some(input.term_months)
    } else {
        periods
            .iter()
            .find(|(_, p_start, p_end)| as_of >= *p_start && as_of <= *p_end)
            .map(|(t, _, _)| *t)
            .or(Some(1))
    };

    // View 1: Original scheduled amortization
    let orig_pmt = crate::fixed_monthly::try_level_payment_cents_millionths(
        input.principal_cents,
        base_rate_m,
        input.term_months,
    )?;
    let mut orig_bal = input.principal_cents;
    let mut orig_rows: Vec<(i64, i64, i64, i64, i64)> = Vec::with_capacity(periods.len());
    for &(t, p_start, p_end) in &periods {
        let (interest, _) = accrue_across_rates_exact(
            orig_bal,
            p_start,
            p_end,
            base_rate_m,
            &rates_m,
            input.convention,
            input.rounding_mode,
            None,
            12,
            None,
            None,
        )?;
        let prin = if t == input.term_months {
            orig_bal
        } else {
            (orig_pmt - interest).max(0).min(orig_bal)
        };
        let end_b = (orig_bal - prin).max(0);
        let orig_total_pmt = checked_add_i64(interest, prin, "origPaymentCents")?;
        orig_rows.push((orig_bal, interest, prin, orig_total_pmt, end_b));
        orig_bal = end_b;
    }

    // View 2: Actual DSI history allocated FIFO to the oldest unpaid term (Issue #16)
    // and accruing day-by-day between every individual receipt (matching replay_dsi_loan).
    struct ActualTermAccum {
        opening_bal: i64,
        paid_int: i64,
        paid_prin: i64,
        end_bal: i64,
        days: i64,
        last_pay_date: Ymd,
        eff_rate: i64,
        total_paid: i64,
    }
    let mut actual_per_term: Vec<Option<ActualTermAccum>> = (0..periods.len()).map(|_| None).collect();
    let mut act_bal = input.principal_cents;
    let mut act_unpaid_int = 0i64;
    let mut prev_pay_date = start;
    let mut fifo_term_idx: usize = 0;

    // Record chronological receipt timeline `(pay_date, bal_after)` for exact per-period day-by-day accrual
    let mut receipt_bal_timeline: Vec<(Ymd, i64)> = Vec::with_capacity(receipts.len());
    for (pay_date, _, p) in &receipts {
        let opening = act_bal;
        let days = days_between_convention(prev_pay_date, *pay_date, input.convention);
        let (accrued, act_eff_rate) = accrue_across_rates_exact(
            act_bal,
            prev_pay_date,
            *pay_date,
            base_rate_m,
            &rates_m,
            input.convention,
            input.rounding_mode,
            None,
            12,
            None,
            None,
        )?;
        let int_due = checked_add_i64(act_unpaid_int, accrued, "actualInterestDueCents")?;
        let (paid_int, paid_prin) = if p.principal_only {
            act_unpaid_int = int_due;
            (0, p.amount_cents.min(act_bal))
        } else {
            let pi = p.amount_cents.min(int_due);
            act_unpaid_int = int_due - pi;
            (pi, (p.amount_cents - pi).min(act_bal))
        };
        act_bal = (act_bal - paid_prin).max(0);
        prev_pay_date = *pay_date;
        receipt_bal_timeline.push((*pay_date, act_bal));

        // Allocate receipt cash FIFO across oldest unpaid terms (so late/catch-up payments satisfy oldest terms first)
        let mut rem_cash = p.amount_cents;
        let mut rem_int = paid_int;
        let mut rem_prin = paid_prin;
        let mut rem_days = days;
        let mut first_slice = true;
        let mut bal_cursor = opening;

        while rem_cash > 0 || first_slice {
            first_slice = false;
            let idx = fifo_term_idx.min(periods.len() - 1);
            let o_pmt = orig_rows[idx].3;
            let already_paid = actual_per_term[idx].as_ref().map(|e| e.total_paid).unwrap_or(0);
            let need = (o_pmt - already_paid).max(0);
            let is_last_term = idx + 1 >= periods.len();

            // Give this term what it still needs (or all remaining cash if this is the last term or insufficient to finish)
            let alloc_cash = if is_last_term || need == 0 || rem_cash <= need {
                rem_cash
            } else {
                need
            };
            let alloc_int = rem_int.min(alloc_cash);
            let alloc_prin = rem_prin.min(alloc_cash - alloc_int);
            let slice_opening = bal_cursor;
            rem_int -= alloc_int;
            rem_prin -= alloc_prin;
            rem_cash -= alloc_cash;
            bal_cursor = (bal_cursor - alloc_prin).max(0);
            let slice_end_bal = if rem_cash == 0 { act_bal } else { bal_cursor };
            let slice_days = rem_days;
            rem_days = 0;

            match &mut actual_per_term[idx] {
                Some(entry) => {
                    entry.paid_int = checked_add_i64(entry.paid_int, alloc_int, "actualInterestCents")?;
                    entry.paid_prin = checked_add_i64(entry.paid_prin, alloc_prin, "actualPrincipalCents")?;
                    entry.end_bal = slice_end_bal;
                    entry.days = checked_add_i64(entry.days, slice_days, "actualDsiDays")?;
                    entry.last_pay_date = *pay_date;
                    entry.eff_rate = act_eff_rate;
                    entry.total_paid = checked_add_i64(entry.total_paid, alloc_cash, "actualTotalPaidCents")?;
                }
                None => {
                    actual_per_term[idx] = Some(ActualTermAccum {
                        opening_bal: slice_opening,
                        paid_int: alloc_int,
                        paid_prin: alloc_prin,
                        end_bal: slice_end_bal,
                        days: slice_days,
                        last_pay_date: *pay_date,
                        eff_rate: act_eff_rate,
                        total_paid: alloc_cash,
                    });
                }
            }

            let entry = actual_per_term[idx].as_ref().unwrap();
            let satisfied = entry.end_bal == 0 || entry.total_paid >= o_pmt;
            if satisfied && fifo_term_idx + 1 < periods.len() {
                fifo_term_idx += 1;
            }
            if rem_cash == 0 {
                break;
            }
        }
    }

    // Trailing unpaid interest as of `as_of`
    let ending_unpaid_interest_cents = if as_of > prev_pay_date && act_bal > 0 {
        let (trail, _) = accrue_across_rates_exact(
            act_bal,
            prev_pay_date,
            as_of,
            base_rate_m,
            &rates_m,
            input.convention,
            input.rounding_mode,
            None,
            12,
            None,
            None,
        )?;
        checked_add_i64(act_unpaid_int, trail, "endingUnpaidInterestCents")?
    } else {
        act_unpaid_int
    };

    // View 3: DSI Re-Amortized View
    let mut rows = Vec::with_capacity(periods.len());
    let mut re_bal = input.principal_cents;
    let mut last_pay_anchor: Option<Ymd> = None;
    let mut used_extended_first_unpaid = false;
    let mut re_future_pmt: Option<i64> = None;
    let mut delinquent_term_count = 0usize;
    let mut paid_term_count = 0usize;

    let active_t = current_active_term.unwrap_or(0);

    for (idx, &(t, p_start, p_end)) in periods.iter().enumerate() {
        let (o_start, o_int, o_prin, o_pmt, o_end) = orig_rows[idx];
        let is_current = current_active_term == Some(t);
        let actual_opt = actual_per_term[idx].as_ref();

        let (re_start, re_int, re_prin, re_end, re_days, is_delinquent, status, row_eff_rate, per_diem_date) =
            if let Some(acc_row) = actual_opt {
                let a_start = acc_row.opening_bal;
                let a_int = acc_row.paid_int;
                let a_prin = acc_row.paid_prin;
                let a_end = acc_row.end_bal;
                let a_days = acc_row.days;
                let a_date = acc_row.last_pay_date;
                let a_rate = acc_row.eff_rate;
                let a_total_paid = acc_row.total_paid;
                let is_full_paid = a_end == 0 || a_total_paid >= o_pmt;
                if is_full_paid {
                    paid_term_count += 1;
                    re_bal = a_end;
                    last_pay_anchor = Some(a_date);
                    used_extended_first_unpaid = false;
                    (a_start, a_int, a_prin, a_end, a_days, false, "PAID".to_string(), a_rate, a_date)
                } else {
                    // Partial payment: never mark PAID, and accrue day-by-day across every receipt
                    // landing inside this term's window [anchor_from, p_end) (zero double-counting across terms!).
                    let past_due = p_end < as_of && (active_t == 0 || t <= active_t);
                    if past_due {
                        delinquent_term_count += 1;
                    }
                    let anchor_from = if !used_extended_first_unpaid {
                        last_pay_anchor.unwrap_or(p_start)
                    } else {
                        p_start
                    };
                    let mut cur_date = anchor_from;
                    let mut cur_bal = a_start;
                    let mut full_term_int = 0i64;
                    let mut last_rate = a_rate;
                    for &(rd, r_bal) in &receipt_bal_timeline {
                        if rd <= anchor_from {
                            cur_bal = r_bal;
                            continue;
                        }
                        if rd > p_end {
                            break;
                        }
                        if rd > cur_date && cur_bal > 0 {
                            let (seg_i, sr) = accrue_across_rates_exact(
                                cur_bal,
                                cur_date,
                                rd,
                                base_rate_m,
                                &rates_m,
                                input.convention,
                                input.rounding_mode,
                                None,
                                12,
                                None,
                                None,
                            )?;
                            full_term_int =
                                checked_add_i64(full_term_int, seg_i, "partialTermInterestCents")?;
                            last_rate = sr;
                        }
                        cur_date = rd;
                        cur_bal = r_bal;
                    }
                    if p_end > cur_date && cur_bal > 0 {
                        let (tail_int, r2) = accrue_across_rates_exact(
                            cur_bal,
                            cur_date,
                            p_end,
                            base_rate_m,
                            &rates_m,
                            input.convention,
                            input.rounding_mode,
                            None,
                            12,
                            None,
                            None,
                        )?;
                        full_term_int =
                            checked_add_i64(full_term_int, tail_int, "partialTermInterestCents")?;
                        last_rate = r2;
                    }
                    let dsi_days = days_between_convention(anchor_from, p_end, input.convention);
                    // Keep projected balance aligned with principal already posted onto this row
                    // even when the partial payment arrived after `p_end` (#252).
                    let row_end_bal = if a_date > p_end { a_end } else { cur_bal };
                    re_bal = row_end_bal;
                    last_pay_anchor = None;
                    used_extended_first_unpaid = false;
                    let st = if past_due { "DELINQUENT" } else { "PARTIAL" };
                    (a_start, full_term_int, a_prin, row_end_bal, dsi_days, past_due, st.to_string(), last_rate, p_end)
                }
            } else if p_end < as_of && (active_t == 0 || t <= active_t) {
                // Delinquent unpaid term: hold balance flat, zero principal reduction
                delinquent_term_count += 1;
                let (anchor_from, dsi_days) = if !used_extended_first_unpaid {
                    if let Some(lp) = last_pay_anchor {
                        used_extended_first_unpaid = true;
                        (lp, days_between_convention(lp, p_end, input.convention))
                    } else {
                        (p_start, days_between_convention(p_start, p_end, input.convention))
                    }
                } else {
                    (p_start, days_between_convention(p_start, p_end, input.convention))
                };
                let (interest, eff_rate) = accrue_across_rates_exact(
                    re_bal,
                    anchor_from,
                    p_end,
                    base_rate_m,
                    &rates_m,
                    input.convention,
                    input.rounding_mode,
                    None,
                    12,
                    None,
                    None,
                )?;
                (re_bal, interest, 0, re_bal, dsi_days, true, "DELINQUENT".to_string(), eff_rate, p_end)
            } else {
                // Current (not yet past due) or future term: re-amortize remaining balance over remaining terms
                let rem_terms = input.term_months - t + 1;
                let (anchor_from, dsi_days) = if !used_extended_first_unpaid {
                    if let Some(lp) = last_pay_anchor {
                        used_extended_first_unpaid = true;
                        (lp, days_between_convention(lp, p_end, input.convention))
                    } else {
                        (p_start, days_between_convention(p_start, p_end, input.convention))
                    }
                } else {
                    (p_start, days_between_convention(p_start, p_end, input.convention))
                };
                let (interest, eff_rate) = accrue_across_rates_exact(
                    re_bal,
                    anchor_from,
                    p_end,
                    base_rate_m,
                    &rates_m,
                    input.convention,
                    input.rounding_mode,
                    None,
                    12,
                    None,
                    None,
                )?;
                let pmt = *re_future_pmt.get_or_insert_with(|| {
                    if re_bal > 0 && rem_terms > 0 {
                        crate::fixed_monthly::try_level_payment_cents_millionths(re_bal, eff_rate, rem_terms)
                            .unwrap_or(0)
                    } else {
                        0
                    }
                });
                let prin = if t == input.term_months {
                    re_bal
                } else {
                    (pmt - interest).max(0).min(re_bal)
                };
                let end_b = (re_bal - prin).max(0);
                let st = if is_current { "CURRENT" } else { "FUTURE" };
                let s_bal = re_bal;
                re_bal = end_b;
                (s_bal, interest, prin, end_b, dsi_days, false, st.to_string(), eff_rate, p_end)
            };

        // True micro-cents (1 cent = 1,000,000 µ¢) matching calendar::calculate_payoff_quote:
        // half-even rounding, active effective period rate (exact millionths), and leap-year-aware basis.
        let basis_days: i128 = match input.convention {
            DayCountConvention::ActualActual | DayCountConvention::ThirtyActual => {
                crate::date::days_in_year(per_diem_date.year) as i128
            }
            DayCountConvention::ActualActualIcma => {
                12 * (days_in_month(per_diem_date.year, per_diem_date.month) as i128)
            }
            DayCountConvention::Actual365 => 365,
            DayCountConvention::Actual360
            | DayCountConvention::Thirty360
            | DayCountConvention::Thirty360Us => 360,
        };
        let per_diem_num = (re_start as i128)
            .checked_mul(row_eff_rate as i128)
            .ok_or_else(|| "reAmortizedPerDiemMicroCents overflow".to_string())?;
        let per_diem_micro = i128_to_i64_checked(
            crate::rounding::round_rational(per_diem_num, basis_days, RoundingMode::RoundHalfEven),
            "reAmortizedPerDiemMicroCents",
        )?;
        let re_total_payment = checked_add_i64(re_int, re_prin, "reAmortizedTotalPaymentCents")?;

        rows.push(DsiThreeViewRow {
            term: t,
            period_start: p_start.to_iso(),
            due_date: p_end.to_iso(),
            orig_start_balance_cents: o_start,
            orig_interest_cents: o_int,
            orig_principal_cents: o_prin,
            orig_payment_cents: o_pmt,
            orig_end_balance_cents: o_end,
            actual_start_balance_cents: actual_opt.map(|a| a.opening_bal),
            actual_interest_cents: actual_opt.map(|a| a.paid_int),
            actual_principal_cents: actual_opt.map(|a| a.paid_prin),
            actual_end_balance_cents: actual_opt.map(|a| a.end_bal),
            actual_dsi_days: actual_opt.map(|a| a.days),
            last_payment_date: actual_opt.map(|a| a.last_pay_date.to_iso()),
            re_amortized_start_balance_cents: re_start,
            re_amortized_interest_cents: re_int,
            re_amortized_principal_cents: re_prin,
            re_amortized_total_payment_cents: re_total_payment,
            re_amortized_end_balance_cents: re_end,
            re_amortized_dsi_days: re_days,
            re_amortized_per_diem_micro_cents: per_diem_micro,
            is_current_active_term: is_current,
            is_delinquent,
            term_status: status,
        });
    }

    let mut original_total_interest_cents = 0i64;
    let mut re_amortized_total_interest_cents = 0i64;
    for r in &rows {
        original_total_interest_cents =
            checked_add_i64(original_total_interest_cents, r.orig_interest_cents, "originalTotalInterestCents")?;
        re_amortized_total_interest_cents = checked_add_i64(
            re_amortized_total_interest_cents,
            r.re_amortized_interest_cents,
            "reAmortizedTotalInterestCents",
        )?;
    }
    let interest_delta_cents = checked_sub_i64(
        re_amortized_total_interest_cents,
        original_total_interest_cents,
        "interestDeltaCents",
    )?;

    Ok(DsiReamortReport {
        start_date: start.to_iso(),
        as_of_date: as_of.to_iso(),
        convention: input.convention,
        rounding_mode: input.rounding_mode,
        current_active_term,
        delinquent_term_count,
        paid_term_count,
        ending_unpaid_interest_cents,
        original_total_interest_cents,
        re_amortized_total_interest_cents,
        interest_delta_cents,
        rows,
    })
}
