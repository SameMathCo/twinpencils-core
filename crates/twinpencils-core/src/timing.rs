//! Payment capture timestamping, ledger timezone normalization, effective value date mechanics
//! (zeroth hour, intraday pro-rata, end-of-day, next business day, cutoff rollover across weekends
//! & US federal holidays), cross-year leap/common accrual splits, Day-0 vs Day-1 conventions,
//! and timing forensics.

use crate::date::{is_leap_year, Ymd};
use crate::rounding::{round_rational, RoundingMode};
use crate::{checked_add_i64, checked_sub_i64, i128_to_i64_checked, MAX_MONETARY_CENTS};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EffectiveDateRule {
    SameDayZerothHour,
    SameDayEndOfDay,
    IntradayProRata,
    NextCalendarDay,
    NextBusinessDay,
    CutoffTimeRollover,
}

impl EffectiveDateRule {
    pub const ALL: [EffectiveDateRule; 6] = [
        Self::SameDayZerothHour,
        Self::SameDayEndOfDay,
        Self::IntradayProRata,
        Self::NextCalendarDay,
        Self::NextBusinessDay,
        Self::CutoffTimeRollover,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::SameDayZerothHour => "Same-Day 00:00 (Zeroth Hour)",
            Self::SameDayEndOfDay => "Same-Day End of Day (24:00)",
            Self::IntradayProRata => "Intraday Pro-Rata (Exact Hour/Minute)",
            Self::NextCalendarDay => "Next Calendar Day (+1d)",
            Self::NextBusinessDay => "Next Business Day (Weekend + Holiday)",
            Self::CutoffTimeRollover => "Cutoff Time Rollover (e.g., 17:00)",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AccrualStartConvention {
    Day0InclusiveHalfOpen,  // [start, end)
    Day1ExclusiveHalfOpen,  // (start, end]
    BothEndpointsInclusive, // [start, end]
    BothEndpointsExclusive, // (start, end)
}

impl AccrualStartConvention {
    pub const ALL: [AccrualStartConvention; 4] = [
        Self::Day0InclusiveHalfOpen,
        Self::Day1ExclusiveHalfOpen,
        Self::BothEndpointsInclusive,
        Self::BothEndpointsExclusive,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Day0InclusiveHalfOpen => "Day-0 Inclusive Half-Open [start, end)",
            Self::Day1ExclusiveHalfOpen => "Day-1 Exclusive Half-Open (start, end]",
            Self::BothEndpointsInclusive => "Both Endpoints Inclusive [start, end]",
            Self::BothEndpointsExclusive => "Both Endpoints Exclusive (start, end)",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ParsedTimestamp {
    pub local_date: Ymd,
    pub seconds_into_day: i64, // 0..86400
    pub offset_minutes: i32,
}

impl ParsedTimestamp {
    /// Convert this capture instant into a target ledger timezone offset (in minutes from UTC).
    pub fn in_timezone(&self, target_offset_minutes: i32) -> ParsedTimestamp {
        let delta_secs = ((target_offset_minutes - self.offset_minutes) as i64) * 60;
        let total_secs = self.local_date.to_epoch_days() * 86_400 + self.seconds_into_day + delta_secs;
        let new_epoch_days = total_secs.div_euclid(86_400);
        let new_secs = total_secs.rem_euclid(86_400);
        ParsedTimestamp {
            local_date: Ymd::from_epoch_days(new_epoch_days),
            seconds_into_day: new_secs,
            offset_minutes: target_offset_minutes,
        }
    }

    pub fn format_iso(&self) -> String {
        let hh = self.seconds_into_day / 3600;
        let mm = (self.seconds_into_day % 3600) / 60;
        let ss = self.seconds_into_day % 60;
        let sign = if self.offset_minutes < 0 { '-' } else { '+' };
        let abs_off = self.offset_minutes.unsigned_abs();
        format!(
            "{}T{:02}:{:02}:{:02}{}{:02}:{:02}",
            self.local_date,
            hh,
            mm,
            ss,
            sign,
            abs_off / 60,
            abs_off % 60
        )
    }
}

/// Parse ISO-8601 timestamp (`YYYY-MM-DDTHH:MM:SSZ`, `YYYY-MM-DDTHH:MM:SS-05:00`, or `YYYY-MM-DD`).
pub fn parse_timestamp(ts: &str) -> Result<ParsedTimestamp, String> {
    let s = ts.trim();
    if !s.is_ascii() {
        return Err(format!("Timestamp must be ASCII ISO-8601: {}", s));
    }
    if s.len() == 10 {
        let date = Ymd::parse(s).ok_or_else(|| format!("Invalid ISO date: {}", s))?;
        return Ok(ParsedTimestamp {
            local_date: date,
            seconds_into_day: 0,
            offset_minutes: 0,
        });
    }
    let bytes = s.as_bytes();
    if bytes.len() < 19
        || (bytes[10] != b'T' && bytes[10] != b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
        || !bytes[11..13].iter().all(|b| b.is_ascii_digit())
        || !bytes[14..16].iter().all(|b| b.is_ascii_digit())
        || !bytes[17..19].iter().all(|b| b.is_ascii_digit())
    {
        return Err(format!("Invalid ISO-8601 timestamp: {}", s));
    }
    let date = Ymd::parse(&s[0..10]).ok_or_else(|| format!("Invalid date part: {}", s))?;
    let hh: i64 = s[11..13].parse().map_err(|_| "Invalid hour")?;
    let mm: i64 = s[14..16].parse().map_err(|_| "Invalid minute")?;
    let ss: i64 = s[17..19].parse().map_err(|_| "Invalid second")?;
    if !(0..=23).contains(&hh) || !(0..=59).contains(&mm) || !(0..=59).contains(&ss) {
        return Err("Time component out of range".into());
    }
    let mut rest = &s[19..];
    // Optional fractional seconds (e.g. `.123` or `.123456`)
    if let Some(after_dot) = rest.strip_prefix('.') {
        let frac_len = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
        if frac_len == 0 {
            return Err("Invalid fractional seconds in timestamp".into());
        }
        rest = &after_dot[frac_len..];
    }
    let offset_minutes = if rest.is_empty() || rest == "Z" || rest == "z" {
        0
    } else if rest.starts_with('+') || rest.starts_with('-') {
        let sign = if rest.starts_with('-') { -1 } else { 1 };
        let body = &rest[1..];
        let (h_str, m_str) = if body.len() == 5 && body.as_bytes()[2] == b':' {
            (&body[0..2], &body[3..5])
        } else if body.len() == 4 {
            (&body[0..2], &body[2..4])
        } else {
            return Err("Invalid timezone offset".into());
        };
        if !h_str.bytes().all(|b| b.is_ascii_digit()) || !m_str.bytes().all(|b| b.is_ascii_digit()) {
            return Err("Invalid timezone offset digits".into());
        }
        let oh: i32 = h_str.parse().map_err(|_| "Invalid offset hour")?;
        let om: i32 = m_str.parse().map_err(|_| "Invalid offset minute")?;
        if oh > 14 || om > 59 || (oh == 14 && om > 0) {
            return Err("Timezone offset out of range".into());
        }
        sign * (oh * 60 + om)
    } else {
        return Err(format!("Invalid timezone suffix in timestamp: {}", rest));
    };
    Ok(ParsedTimestamp {
        local_date: date,
        seconds_into_day: hh * 3600 + mm * 60 + ss,
        offset_minutes,
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TimingEvaluationInput {
    pub origination_date: String,
    pub period_end_date: String,
    pub payment_captured_at: String,
    pub principal_cents: i64,
    pub payment_amount_cents: i64,
    pub annual_rate_bps: i64,
    pub cutoff_hour: u8,
    pub cutoff_minute: u8,
    pub accrual_start: AccrualStartConvention,
    /// Optional servicer ledger timezone offset in minutes from UTC (e.g. -300 for EST, -480 for PST).
    /// When omitted, defaults to the capture timestamp's own offset.
    #[serde(default)]
    pub ledger_tz_offset_minutes: Option<i32>,
    /// Optional additional custom non-business holiday dates (`YYYY-MM-DD`).
    #[serde(default)]
    pub custom_holidays: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimingRuleOutcome {
    pub rule: EffectiveDateRule,
    pub label: String,
    pub effective_date: String,
    pub intraday_fraction_pct: String,
    pub pre_payment_days: String,
    pub post_payment_days: String,
    pub total_interest_cents: i64,
    pub delta_vs_zeroth_hour_cents: i64,
    pub notes: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccrualConventionRow {
    pub convention: AccrualStartConvention,
    pub label: String,
    pub total_days: i64,
    pub zeroth_hour_interest_cents: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimingEvaluationReport {
    pub origination_date: String,
    pub period_end_date: String,
    pub payment_captured_at: String,
    pub ledger_local_timestamp: String,
    pub timezone_shifted_date: bool,
    pub captured_date_is_business_day: bool,
    pub captured_date_is_holiday: bool,
    pub accrual_start: AccrualStartConvention,
    pub outcomes: Vec<TimingRuleOutcome>,
    pub convention_matrix: Vec<AccrualConventionRow>,
}

fn effective_moment_seconds(
    parsed: &ParsedTimestamp,
    rule: EffectiveDateRule,
    cutoff_hour: u8,
    cutoff_minute: u8,
    custom_holidays: &[Ymd],
) -> (Ymd, i64, String) {
    let cutoff_secs = (cutoff_hour as i64) * 3600 + (cutoff_minute as i64) * 60;
    match rule {
        EffectiveDateRule::SameDayZerothHour => (
            parsed.local_date,
            0,
            "Borrower credited at 00:00 on ledger capture date; no interest on paid principal that day.".into(),
        ),
        EffectiveDateRule::SameDayEndOfDay => (
            parsed.local_date.add_days(1),
            0,
            "Payment applied at 24:00 (end of capture day); full capture day accrues at pre-payment balance.".into(),
        ),
        EffectiveDateRule::IntradayProRata => (
            parsed.local_date,
            parsed.seconds_into_day,
            format!(
                "Exact intraday split at {:02}:{:02}:{:02} ({} / 86400 of day).",
                parsed.seconds_into_day / 3600,
                (parsed.seconds_into_day % 3600) / 60,
                parsed.seconds_into_day % 60,
                parsed.seconds_into_day
            ),
        ),
        EffectiveDateRule::NextCalendarDay => (
            parsed.local_date.add_days(1),
            0,
            "Credited next calendar day at 00:00.".into(),
        ),
        EffectiveDateRule::NextBusinessDay => {
            let next = parsed.local_date.next_business_day(custom_holidays);
            let skip = parsed.local_date.days_between(next);
            (
                next,
                0,
                format!("Rolled +{} calendar day(s) to next US business day {}.", skip, next),
            )
        }
        EffectiveDateRule::CutoffTimeRollover => {
            let is_biz = parsed.local_date.is_business_day(custom_holidays);
            if is_biz && parsed.seconds_into_day < cutoff_secs {
                (
                    parsed.local_date,
                    0,
                    format!(
                        "Captured before {:02}:{:02} cutoff on a business day → same-day 00:00 credit.",
                        cutoff_hour, cutoff_minute
                    ),
                )
            } else {
                let rolled = if is_biz {
                    parsed.local_date.next_business_day(custom_holidays)
                } else {
                    parsed.local_date.same_or_next_business_day(custom_holidays)
                };
                (
                    rolled,
                    0,
                    format!(
                        "Past {:02}:{:02} cutoff or non-business day → rolled to next business day {}.",
                        cutoff_hour, cutoff_minute, rolled
                    ),
                )
            }
        }
    }
}

/// Split an exact `[start_sec, end_sec)` epoch-second interval into `(leap_secs, common_secs)`
/// so cross-year intervals across Dec 31 -> Jan 1 accrue at 366-day vs 365-day rates accurately.
fn split_leap_common_seconds(start_sec: i64, end_sec: i64) -> (i128, i128) {
    if end_sec <= start_sec {
        return (0, 0);
    }
    let mut leap_secs = 0i128;
    let mut common_secs = 0i128;
    let mut cursor = start_sec;
    while cursor < end_sec {
        let day = Ymd::from_epoch_days(cursor.div_euclid(86_400));
        let next_jan1_sec = Ymd::new(day.year + 1, 1, 1).unwrap().to_epoch_days() * 86_400;
        let seg_end = next_jan1_sec.min(end_sec);
        let dur = (seg_end - cursor) as i128;
        if is_leap_year(day.year) {
            leap_secs += dur;
        } else {
            common_secs += dur;
        }
        cursor = seg_end;
    }
    (leap_secs, common_secs)
}

fn accrual_window_epoch_secs(start: Ymd, end: Ymd, conv: AccrualStartConvention) -> (i64, i64) {
    let s = start.to_epoch_days() * 86_400;
    let e = end.to_epoch_days() * 86_400;
    match conv {
        AccrualStartConvention::Day0InclusiveHalfOpen => (s, e),
        AccrualStartConvention::Day1ExclusiveHalfOpen => (s + 86_400, e + 86_400),
        AccrualStartConvention::BothEndpointsInclusive => (s, e + 86_400),
        AccrualStartConvention::BothEndpointsExclusive => (s + 86_400, e.max(s + 86_400)),
    }
}

pub fn evaluate_payment_timing(input: &TimingEvaluationInput) -> Result<TimingEvaluationReport, String> {
    let orig = Ymd::parse(&input.origination_date)
        .ok_or_else(|| format!("Invalid originationDate: {}", input.origination_date))?;
    let end = Ymd::parse(&input.period_end_date)
        .ok_or_else(|| format!("Invalid periodEndDate: {}", input.period_end_date))?;
    if end <= orig {
        return Err("periodEndDate must be after originationDate".into());
    }
    if !(1..=MAX_MONETARY_CENTS).contains(&input.principal_cents)
        || !(1..=MAX_MONETARY_CENTS).contains(&input.payment_amount_cents)
    {
        return Err(format!(
            "Principal and payment must be between 1 and {}",
            MAX_MONETARY_CENTS
        ));
    }
    if !(0..=100_000).contains(&input.annual_rate_bps) {
        return Err("annualRateBps must be between 0 and 100000".into());
    }
    if input.cutoff_hour > 23 || input.cutoff_minute > 59 {
        return Err("Cutoff hour must be 0..23 and minute 0..59".into());
    }
    if let Some(off) = input.ledger_tz_offset_minutes {
        if !(-720..=840).contains(&off) {
            return Err("ledgerTzOffsetMinutes must be between -720 and +840".into());
        }
    }

    let raw_parsed = parse_timestamp(&input.payment_captured_at)?;
    let target_offset = input.ledger_tz_offset_minutes.unwrap_or(raw_parsed.offset_minutes);
    let ledger_parsed = raw_parsed.in_timezone(target_offset);
    let timezone_shifted_date = ledger_parsed.local_date != raw_parsed.local_date;

    if ledger_parsed.local_date < orig || ledger_parsed.local_date > end {
        return Err(format!(
            "Ledger-normalized capture date ({}) must fall between {} and {}",
            ledger_parsed.local_date, orig, end
        ));
    }

    let mut custom_holidays: Vec<Ymd> = Vec::with_capacity(input.custom_holidays.len());
    for h in &input.custom_holidays {
        let d = Ymd::parse(h).ok_or_else(|| format!("Invalid customHoliday date: {}", h))?;
        custom_holidays.push(d);
    }

    let compute_for_rule =
        |rule: EffectiveDateRule, conv: AccrualStartConvention| -> Result<(Ymd, i64, i64, i64, i64, String), String> {
            let (eff_date, eff_sec, notes) = effective_moment_seconds(
                &ledger_parsed,
                rule,
                input.cutoff_hour,
                input.cutoff_minute,
                &custom_holidays,
            );
            let (win_start, win_end) = accrual_window_epoch_secs(orig, end, conv);
            let eff_epoch_sec = (eff_date.to_epoch_days() * 86_400 + eff_sec).clamp(win_start, win_end);

            let pre_secs = (eff_epoch_sec - win_start).max(0);
            let post_secs = (win_end - eff_epoch_sec).max(0);

            let (pre_leap, pre_common) = split_leap_common_seconds(win_start, eff_epoch_sec);
            let (post_leap, post_common) = split_leap_common_seconds(eff_epoch_sec, win_end);

            let den = 10_000i128 * 366 * 365 * 86_400;
            let pre_weight = pre_leap
                .checked_mul(365)
                .and_then(|a| pre_common.checked_mul(366).and_then(|b| a.checked_add(b)))
                .ok_or_else(|| "timing interest pre-payment weight overflow".to_string())?;
            let pre_num = (input.principal_cents as i128)
                .checked_mul(pre_weight)
                .and_then(|v| v.checked_mul(input.annual_rate_bps as i128))
                .ok_or_else(|| "timing interest pre-payment numerator overflow".to_string())?;
            let pre_interest =
                i128_to_i64_checked(round_rational(pre_num, den, RoundingMode::RoundHalfEven), "preInterestCents")?;

            // Apply payment to accrued pre-payment interest first, then principal (matching DSI waterfall)
            let applied_interest = input.payment_amount_cents.min(pre_interest);
            let applied_principal = (input.payment_amount_cents - applied_interest).min(input.principal_cents);
            let post_principal = (input.principal_cents - applied_principal).max(0);

            let post_weight = post_leap
                .checked_mul(365)
                .and_then(|a| post_common.checked_mul(366).and_then(|b| a.checked_add(b)))
                .ok_or_else(|| "timing interest post-payment weight overflow".to_string())?;
            let post_num = (post_principal as i128)
                .checked_mul(post_weight)
                .and_then(|v| v.checked_mul(input.annual_rate_bps as i128))
                .ok_or_else(|| "timing interest post-payment numerator overflow".to_string())?;
            let post_interest =
                i128_to_i64_checked(round_rational(post_num, den, RoundingMode::RoundHalfEven), "postInterestCents")?;
            let interest = checked_add_i64(pre_interest, post_interest, "totalInterestCents")?;
            Ok((eff_date, eff_sec, pre_secs, post_secs, interest, notes))
        };

    let (_, _, _, _, zeroth_interest, _) =
        compute_for_rule(EffectiveDateRule::SameDayZerothHour, input.accrual_start)?;

    let mut outcomes = Vec::with_capacity(6);
    for &rule in &EffectiveDateRule::ALL {
        let (eff_date, eff_sec, pre_secs, post_secs, interest, notes) =
            compute_for_rule(rule, input.accrual_start)?;
        let fmt_days = |secs: i64| -> String {
            let scaled = round_rational((secs as i128) * 100, 86_400, RoundingMode::RoundHalfEven);
            format!("{}.{:02}", scaled / 100, (scaled % 100).abs())
        };
        let pct_scaled = round_rational((eff_sec as i128) * 10_000, 86_400, RoundingMode::RoundHalfEven);
        let intraday_fraction_pct = format!("{}.{:02}%", pct_scaled / 100, (pct_scaled % 100).abs());
        outcomes.push(TimingRuleOutcome {
            rule,
            label: rule.label().into(),
            effective_date: eff_date.to_iso(),
            intraday_fraction_pct,
            pre_payment_days: fmt_days(pre_secs),
            post_payment_days: fmt_days(post_secs),
            total_interest_cents: interest,
            delta_vs_zeroth_hour_cents: checked_sub_i64(interest, zeroth_interest, "deltaVsZerothHourCents")?,
            notes,
        });
    }

    let convention_matrix = AccrualStartConvention::ALL
        .iter()
        .map(|&conv| {
            let (ws, we) = accrual_window_epoch_secs(orig, end, conv);
            let (_, _, _, _, interest, _) = compute_for_rule(EffectiveDateRule::SameDayZerothHour, conv)?;
            Ok(AccrualConventionRow {
                convention: conv,
                label: conv.label().into(),
                total_days: (we - ws) / 86_400,
                zeroth_hour_interest_cents: interest,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;

    Ok(TimingEvaluationReport {
        origination_date: orig.to_iso(),
        period_end_date: end.to_iso(),
        payment_captured_at: input.payment_captured_at.clone(),
        ledger_local_timestamp: ledger_parsed.format_iso(),
        timezone_shifted_date,
        captured_date_is_business_day: ledger_parsed.local_date.is_business_day(&custom_holidays),
        captured_date_is_holiday: ledger_parsed.local_date.is_us_federal_holiday()
            || custom_holidays.contains(&ledger_parsed.local_date),
        accrual_start: input.accrual_start,
        outcomes,
        convention_matrix,
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimingForensicsCandidate {
    pub rule: EffectiveDateRule,
    pub label: String,
    pub effective_date: String,
    pub expected_interest_cents: i64,
    pub delta_cents: i64,
    pub exact_match: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimingForensicsReport {
    pub observed_interest_cents: i64,
    pub exact_matches: Vec<TimingForensicsCandidate>,
    pub candidates: Vec<TimingForensicsCandidate>,
    pub diagnosis: String,
}

/// Reverse-engineers which payment effective-date rule explains an external servicer's observed interest.
pub fn infer_payment_timing_rule(
    input: &TimingEvaluationInput,
    observed_interest_cents: i64,
) -> Result<TimingForensicsReport, String> {
    let report = evaluate_payment_timing(input)?;
    let mut candidates: Vec<TimingForensicsCandidate> = report
        .outcomes
        .iter()
        .map(|o| {
            let delta = checked_sub_i64(observed_interest_cents, o.total_interest_cents, "deltaCents")?;
            Ok(TimingForensicsCandidate {
                rule: o.rule,
                label: o.label.clone(),
                effective_date: o.effective_date.clone(),
                expected_interest_cents: o.total_interest_cents,
                delta_cents: delta,
                exact_match: delta == 0,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    candidates.sort_by_key(|c| c.delta_cents.unsigned_abs());
    let exact_matches: Vec<TimingForensicsCandidate> =
        candidates.iter().filter(|c| c.exact_match).cloned().collect();

    let max_modeled = report
        .outcomes
        .iter()
        .map(|o| o.total_interest_cents)
        .max()
        .unwrap_or(0);
    let diagnosis = if exact_matches.len() == 1 {
        format!(
            "Uniquely matched {} (effective {}, 0¢ error){}.",
            exact_matches[0].label,
            exact_matches[0].effective_date,
            if report.timezone_shifted_date {
                " after ledger timezone date shift"
            } else {
                ""
            }
        )
    } else if !exact_matches.is_empty() {
        format!(
            "{} timing rules produce {}¢ (e.g. {}).",
            exact_matches.len(),
            observed_interest_cents,
            exact_matches[0].label
        )
    } else if observed_interest_cents > max_modeled {
        let excess = checked_sub_i64(observed_interest_cents, max_modeled, "excessInterestCents")?;
        format!(
            "Observed {}¢ is higher than all six modeled posting rules (highest modeled rule: {}¢ by +{}¢); check for delayed clearing, custom holidays, or timezone offset differences.",
            observed_interest_cents,
            max_modeled,
            excess
        )
    } else {
        format!(
            "No standard effective-date rule matches {}¢ exactly (closest: {} off by {}¢).",
            observed_interest_cents, candidates[0].label, candidates[0].delta_cents
        )
    };

    Ok(TimingForensicsReport {
        observed_interest_cents,
        exact_matches,
        candidates,
        diagnosis,
    })
}
