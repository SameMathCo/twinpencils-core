//! All 12 canonical mathematical rounding modes, 5-stage precision/flush lifecycle simulation,
//! and reverse-engineering rounding forensics — pure i128 rational math (zero floats).

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RoundingMode {
    RoundUp,        // Away from zero
    RoundDown,      // Toward zero (truncate)
    RoundCeil,      // Toward +infinity
    RoundFloor,     // Toward -infinity
    RoundHalfUp,    // Ties away from zero
    RoundHalfDown,  // Ties toward zero
    #[default]
    RoundHalfEven,  // Banker's rounding (ties to even)
    RoundHalfOdd,   // Ties to odd
    RoundHalfCeil,  // Ties toward +infinity
    RoundHalfFloor, // Ties toward -infinity
    RoundToEven,    // Any non-zero fraction moves to nearest/directed even integer
    RoundToOdd,     // Sticky / jamming rounding (eliminates double-rounding bias)
}

impl RoundingMode {
    pub const ALL: [RoundingMode; 12] = [
        RoundingMode::RoundUp,
        RoundingMode::RoundDown,
        RoundingMode::RoundCeil,
        RoundingMode::RoundFloor,
        RoundingMode::RoundHalfUp,
        RoundingMode::RoundHalfDown,
        RoundingMode::RoundHalfEven,
        RoundingMode::RoundHalfOdd,
        RoundingMode::RoundHalfCeil,
        RoundingMode::RoundHalfFloor,
        RoundingMode::RoundToEven,
        RoundingMode::RoundToOdd,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::RoundUp => "ROUND_UP (Away from 0)",
            Self::RoundDown => "ROUND_DOWN (Toward 0 / Truncate)",
            Self::RoundCeil => "ROUND_CEIL (Toward +∞)",
            Self::RoundFloor => "ROUND_FLOOR (Toward −∞)",
            Self::RoundHalfUp => "ROUND_HALF_UP (Ties away from 0)",
            Self::RoundHalfDown => "ROUND_HALF_DOWN (Ties toward 0)",
            Self::RoundHalfEven => "ROUND_HALF_EVEN (Banker's / Ties to even)",
            Self::RoundHalfOdd => "ROUND_HALF_ODD (Ties to odd)",
            Self::RoundHalfCeil => "ROUND_HALF_CEIL (Ties toward +∞)",
            Self::RoundHalfFloor => "ROUND_HALF_FLOOR (Ties toward −∞)",
            Self::RoundToEven => "ROUND_TO_EVEN (Directed to even)",
            Self::RoundToOdd => "ROUND_TO_ODD (Sticky / Jamming)",
        }
    }
}

/// Round exact signed rational `numerator / denominator` (`denominator > 0`) to an integer
/// using any of the 12 canonical mathematical rounding modes.
pub fn round_rational(numerator: i128, denominator: i128, mode: RoundingMode) -> i128 {
    assert!(denominator > 0, "denominator must be positive");
    if numerator == i128::MIN && denominator == 1 {
        return i128::MIN;
    }
    let neg = numerator < 0;
    let abs_num = numerator.unsigned_abs();
    let den = denominator as u128;
    let whole = (abs_num / den) as i128;
    let rem = abs_num % den;

    if rem == 0 {
        return if neg { -whole } else { whole };
    }

    let signed_whole = if neg { -whole } else { whole };
    let away = if neg { -(whole + 1) } else { whole + 1 };
    let twice_rem = rem * 2;

    match mode {
        RoundingMode::RoundUp => away,
        RoundingMode::RoundDown => signed_whole,
        RoundingMode::RoundCeil => if neg { signed_whole } else { whole + 1 },
        RoundingMode::RoundFloor => if neg { -(whole + 1) } else { signed_whole },
        RoundingMode::RoundHalfUp => {
            if twice_rem >= den { away } else { signed_whole }
        }
        RoundingMode::RoundHalfDown => {
            if twice_rem > den { away } else { signed_whole }
        }
        RoundingMode::RoundHalfEven => {
            if twice_rem > den {
                away
            } else if twice_rem < den {
                signed_whole
            } else if whole % 2 != 0 {
                away
            } else {
                signed_whole
            }
        }
        RoundingMode::RoundHalfOdd => {
            if twice_rem > den {
                away
            } else if twice_rem < den {
                signed_whole
            } else if whole % 2 == 0 {
                away
            } else {
                signed_whole
            }
        }
        RoundingMode::RoundHalfCeil => {
            if twice_rem > den {
                away
            } else if twice_rem < den || neg {
                signed_whole
            } else {
                whole + 1
            }
        }
        RoundingMode::RoundHalfFloor => {
            if twice_rem > den {
                away
            } else if twice_rem < den {
                signed_whole
            } else if neg {
                -(whole + 1)
            } else {
                signed_whole
            }
        }
        RoundingMode::RoundToEven => {
            // Non-zero fractional remainder: move to the even neighbor of the interval.
            if whole % 2 == 0 { signed_whole } else { away }
        }
        RoundingMode::RoundToOdd => {
            // Sticky / jamming: if truncated integer is even and remainder != 0, jam to odd.
            if whole % 2 == 0 { away } else { signed_whole }
        }
    }
}

/// Evaluate a decimal string (e.g. "12.345" or "-2.5") rounded to `decimals` places across all 12 modes.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoundingComparisonRow {
    pub mode: RoundingMode,
    pub label: String,
    pub rounded: String,
    pub delta: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoundingComparisonReport {
    pub input: String,
    pub decimals: u32,
    pub exact_numerator: String,
    pub exact_denominator: String,
    pub rows: Vec<RoundingComparisonRow>,
}

pub fn parse_decimal_rational(input: &str) -> Result<(i128, i128), String> {
    let s = input.trim();
    if s.is_empty() {
        return Err("Value is empty".into());
    }
    let (neg, body) = if let Some(rest) = s.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = s.strip_prefix('+') {
        (false, rest)
    } else {
        (false, s)
    };
    let mut parts = body.split('.');
    let int_part = parts.next().unwrap_or("");
    let frac_part = parts.next().unwrap_or("");
    if parts.next().is_some() {
        return Err("Invalid decimal number".into());
    }
    if int_part.is_empty() && frac_part.is_empty() {
        return Err("Invalid decimal number".into());
    }
    if !int_part.bytes().all(|b| b.is_ascii_digit()) || !frac_part.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Decimal must contain only digits".into());
    }
    if frac_part.len() > 38 {
        return Err("Too many decimal places".into());
    }
    let digits = format!("{}{}", if int_part.is_empty() { "0" } else { int_part }, frac_part);
    let mut num: i128 = digits.parse().map_err(|_| "Number out of range".to_string())?;
    if neg {
        num = num.checked_neg().ok_or_else(|| "Number out of range".to_string())?;
    }
    let den = 10i128
        .checked_pow(frac_part.len() as u32)
        .ok_or_else(|| "Too many decimal places".to_string())?;
    Ok((num, den))
}

fn format_scaled(value: i128, decimals: u32) -> String {
    if decimals == 0 {
        return value.to_string();
    }
    let neg = value < 0;
    let abs = value.unsigned_abs();
    let scale = 10u128.pow(decimals);
    let whole = abs / scale;
    let frac = abs % scale;
    let sign = if neg && (whole > 0 || frac > 0) { "-" } else { "" };
    format!("{}{}.{:0width$}", sign, whole, frac, width = decimals as usize)
}

pub fn compare_all_rounding_modes(input: &str, decimals: u32) -> Result<RoundingComparisonReport, String> {
    if decimals > 8 {
        return Err("Decimals must be between 0 and 8".into());
    }
    let (num, den) = parse_decimal_rational(input)?;
    let scale = 10i128.pow(decimals);
    let scaled_num = num.checked_mul(scale).ok_or_else(|| "Scaled value overflow".to_string())?;

    let rows = RoundingMode::ALL
        .iter()
        .map(|&mode| {
            let rounded_int = round_rational(scaled_num, den, mode);
            // Exact delta = rounded_int / scale - num / den = (rounded_int * den - scaled_num) / (scale * den)
            let diff_num = rounded_int
                .checked_mul(den)
                .and_then(|v| v.checked_sub(scaled_num))
                .ok_or_else(|| "Rounding delta numerator overflowed i128".to_string())?;
            // Format delta to max(decimals + 2, 4) decimal places for readability
            let display_dec = (decimals + 4).min(8);
            let mult = 10i128.pow(display_dec - decimals);
            let delta_scaled = if den % mult == 0 {
                round_rational(diff_num, den / mult, RoundingMode::RoundHalfEven)
            } else {
                let scaled_diff = diff_num
                    .checked_mul(mult)
                    .ok_or_else(|| "Rounding delta scaling overflowed i128".to_string())?;
                round_rational(scaled_diff, den, RoundingMode::RoundHalfEven)
            };
            let delta_str = format_scaled(delta_scaled, display_dec);
            let signed_delta = if diff_num > 0 && !delta_str.starts_with('+') {
                format!("+{}", delta_str)
            } else {
                delta_str
            };
            Ok(RoundingComparisonRow {
                mode,
                label: mode.label().into(),
                rounded: format_scaled(rounded_int, decimals),
                delta: signed_delta,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;

    Ok(RoundingComparisonReport {
        input: input.trim().to_string(),
        decimals,
        exact_numerator: num.to_string(),
        exact_denominator: den.to_string(),
        rows,
    })
}

/// Residue lifecycle policy for multi-period interest accrual.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ResiduePolicy {
    #[default]
    Swallowed,
    FlushAtThreshold,
    FlushAtMaturity,
    CompoundInBalance,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoundingSimulationInput {
    pub principal_cents: i64,
    #[serde(default = "crate::calendar::rate_not_given", skip_serializing_if = "crate::calendar::is_rate_not_given")]
    pub annual_rate_bps: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annual_rate_pct: Option<f64>,
    pub term_months: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_payment_cents: Option<i64>,
    pub mode: RoundingMode,
    pub residue_policy: ResiduePolicy,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoundingSimulationPeriod {
    pub period: u32,
    pub opening_cents: i64,
    pub exact_interest_micro_cents: i64,
    pub billed_interest_cents: i64,
    pub flushed_cents: i64,
    pub residue_micro_cents: i64,
    pub principal_cents: i64,
    pub payment_cents: i64,
    pub closing_cents: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoundingSimulationReport {
    pub mode: RoundingMode,
    pub residue_policy: ResiduePolicy,
    pub regular_payment_cents: i64,
    pub total_interest_cents: i64,
    pub total_flushed_cents: i64,
    pub ending_residue_micro_cents: i64,
    pub periods: Vec<RoundingSimulationPeriod>,
}

/// Simulate monthly amortization under any of the 12 rounding modes and 4 residue lifecycles.
/// Uses exact 10^6 micro-cent fixed-point scaling (1 cent = 1,000,000 micro-cents).
pub fn simulate_rounding_lifecycle(input: &RoundingSimulationInput) -> Result<RoundingSimulationReport, String> {
    if !(1..=crate::MAX_MONETARY_CENTS).contains(&input.principal_cents)
        || input.term_months == 0
        || input.term_months > 360
    {
        return Err(format!(
            "Principal must be 1..={} and term 1..360 months",
            crate::MAX_MONETARY_CENTS
        ));
    }
    let rate_m = crate::calendar::resolve_rate_millionths(input.annual_rate_bps, input.annual_rate_pct)?;
    if !(0..=1_000_000).contains(&rate_m) {
        return Err("Annual rate must be 0..=100% (10000 bps)".into());
    }

    let pmt = match input.contract_payment_cents {
        Some(cp) => {
            if !(1..=crate::MAX_MONETARY_CENTS).contains(&cp) {
                return Err(format!(
                    "contractPaymentCents must be 1..={}",
                    crate::MAX_MONETARY_CENTS
                ));
            }
            cp
        }
        None => crate::fixed_monthly::try_level_payment_cents_millionths(
            input.principal_cents,
            rate_m,
            input.term_months,
        )?,
    };

    const MICRO: i128 = 1_000_000;
    let mut balance_micro: i128 = (input.principal_cents as i128) * MICRO;
    let mut residue_micro: i128 = 0;
    let mut total_interest_cents: i64 = 0;
    let mut total_flushed_cents: i64 = 0;
    let mut periods = Vec::with_capacity(input.term_months as usize);

    for period in 1..=input.term_months {
        let opening_cents =
            crate::i128_to_i64_checked(round_rational(balance_micro, MICRO, RoundingMode::RoundHalfEven), "openingCents")?;

        // Exact monthly interest in micro-cents: base * annualRateBps / 120000
        let base_micro = match input.residue_policy {
            ResiduePolicy::CompoundInBalance => balance_micro,
            _ => (opening_cents as i128) * MICRO,
        };
        let exact_interest_micro = round_rational(
            base_micro * (rate_m as i128),
            12_000_000,
            RoundingMode::RoundHalfEven,
        );

        let raw_billed_cents = round_rational(exact_interest_micro, MICRO, input.mode);
        let period_residue = exact_interest_micro - raw_billed_cents * MICRO;

        let mut flushed_cents: i128 = 0;
        match input.residue_policy {
            ResiduePolicy::Swallowed => {
                residue_micro += period_residue; // track diagnostic drift even though swallowed
            }
            ResiduePolicy::FlushAtThreshold => {
                residue_micro += period_residue;
                while residue_micro >= MICRO {
                    flushed_cents += 1;
                    residue_micro -= MICRO;
                }
                while residue_micro <= -MICRO {
                    flushed_cents -= 1;
                    residue_micro += MICRO;
                }
                if period == input.term_months && residue_micro != 0 {
                    let final_flush = round_rational(residue_micro, MICRO, input.mode);
                    flushed_cents += final_flush;
                    residue_micro -= final_flush * MICRO;
                }
            }
            ResiduePolicy::FlushAtMaturity => {
                residue_micro += period_residue;
                if period == input.term_months && residue_micro != 0 {
                    let final_flush = round_rational(residue_micro, MICRO, input.mode);
                    flushed_cents += final_flush;
                    residue_micro -= final_flush * MICRO;
                }
            }
            ResiduePolicy::CompoundInBalance => {
                // Unrounded residue stays inside the interest-bearing balance
                residue_micro = period_residue;
            }
        }

        let billed_interest_cents =
            crate::i128_to_i64_checked(raw_billed_cents + flushed_cents, "billedInterestCents")?;
        let principal_paid_cents = if period == input.term_months {
            opening_cents
        } else {
            (pmt - billed_interest_cents).max(0).min(opening_cents)
        };
        let payment_cents = crate::checked_add_i64(principal_paid_cents, billed_interest_cents, "paymentCents")?;

        if input.residue_policy == ResiduePolicy::CompoundInBalance {
            if period == input.term_months {
                balance_micro = 0;
            } else {
                balance_micro = (balance_micro + exact_interest_micro - (payment_cents as i128) * MICRO).max(0);
            }
        } else {
            balance_micro = ((opening_cents - principal_paid_cents) as i128) * MICRO;
        }

        let closing_cents =
            crate::i128_to_i64_checked(round_rational(balance_micro, MICRO, RoundingMode::RoundHalfEven), "closingCents")?;
        total_interest_cents = crate::checked_add_i64(total_interest_cents, billed_interest_cents, "totalInterestCents")?;
        let flushed_i64 = crate::i128_to_i64_checked(flushed_cents, "flushedCents")?;
        total_flushed_cents = crate::checked_add_i64(total_flushed_cents, flushed_i64, "totalFlushedCents")?;

        periods.push(RoundingSimulationPeriod {
            period,
            opening_cents,
            exact_interest_micro_cents: crate::i128_to_i64_checked(exact_interest_micro, "exactInterestMicroCents")?,
            billed_interest_cents,
            flushed_cents: flushed_i64,
            residue_micro_cents: crate::i128_to_i64_checked(residue_micro, "residueMicroCents")?,
            principal_cents: principal_paid_cents,
            payment_cents,
            closing_cents,
        });
    }

    Ok(RoundingSimulationReport {
        mode: input.mode,
        residue_policy: input.residue_policy,
        regular_payment_cents: pmt,
        total_interest_cents,
        total_flushed_cents,
        ending_residue_micro_cents: crate::i128_to_i64_checked(residue_micro, "endingResidueMicroCents")?,
        periods,
    })
}

/// Forensics: infer which (RoundingMode, ResiduePolicy) explains an observed interest vector.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForensicsCandidate {
    pub mode: RoundingMode,
    pub residue_policy: ResiduePolicy,
    pub exact_match: bool,
    pub max_abs_delta_cents: i64,
    pub total_abs_delta_cents: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoundingForensicsReport {
    pub observed_interest_cents: Vec<i64>,
    pub exact_matches: Vec<ForensicsCandidate>,
    pub closest_candidates: Vec<ForensicsCandidate>,
    pub diagnosis: String,
}

pub fn infer_rounding_policy(
    principal_cents: i64,
    annual_rate_bps: i64,
    term_months: u32,
    observed_interest_cents: &[i64],
) -> Result<RoundingForensicsReport, String> {
    infer_rounding_policy_with_rate_pct(
        principal_cents,
        annual_rate_bps,
        None,
        term_months,
        observed_interest_cents,
    )
}

/// Forensics with optional exact sub-basis-point `annual_rate_pct` (#104).
pub fn infer_rounding_policy_with_rate_pct(
    principal_cents: i64,
    annual_rate_bps: i64,
    annual_rate_pct: Option<f64>,
    term_months: u32,
    observed_interest_cents: &[i64],
) -> Result<RoundingForensicsReport, String> {
    infer_rounding_policy_with_options(
        principal_cents,
        annual_rate_bps,
        annual_rate_pct,
        term_months,
        observed_interest_cents,
        None,
    )
}

/// Forensics with optional exact sub-basis-point `annual_rate_pct` (#104) and explicit
/// `contract_payment_cents` (#145 Missing #7, e.g., when lenders round scheduled payments up).
pub fn infer_rounding_policy_with_options(
    principal_cents: i64,
    annual_rate_bps: i64,
    annual_rate_pct: Option<f64>,
    term_months: u32,
    observed_interest_cents: &[i64],
    contract_payment_cents: Option<i64>,
) -> Result<RoundingForensicsReport, String> {
    if observed_interest_cents.is_empty() {
        return Err("Provide at least one observed interest period in cents".into());
    }
    if observed_interest_cents.len() > term_months as usize {
        return Err(format!(
            "Observed interest length ({}) exceeds termMonths ({})",
            observed_interest_cents.len(),
            term_months
        ));
    }
    let policies = [
        ResiduePolicy::Swallowed,
        ResiduePolicy::FlushAtThreshold,
        ResiduePolicy::FlushAtMaturity,
        ResiduePolicy::CompoundInBalance,
    ];
    let mut candidates = Vec::new();
    for &mode in &RoundingMode::ALL {
        for &residue_policy in &policies {
            let sim = simulate_rounding_lifecycle(&RoundingSimulationInput {
                principal_cents,
                annual_rate_bps,
                annual_rate_pct,
                term_months,
                contract_payment_cents,
                mode,
                residue_policy,
            })?;
            let n = observed_interest_cents.len().min(sim.periods.len());
            let mut max_abs = 0i128;
            let mut total_abs = 0i128;
            for i in 0..n {
                let d = ((sim.periods[i].billed_interest_cents as i128) - (observed_interest_cents[i] as i128)).abs();
                if d > max_abs {
                    max_abs = d;
                }
                total_abs = total_abs
                    .checked_add(d)
                    .ok_or_else(|| "totalAbsDeltaCents overflows i128 bounds".to_string())?;
            }
            candidates.push(ForensicsCandidate {
                mode,
                residue_policy,
                exact_match: total_abs == 0,
                max_abs_delta_cents: crate::i128_to_i64_checked(max_abs, "maxAbsDeltaCents")?,
                total_abs_delta_cents: crate::i128_to_i64_checked(total_abs, "totalAbsDeltaCents")?,
            });
        }
    }
    candidates.sort_by_key(|c| (c.total_abs_delta_cents, c.max_abs_delta_cents));
    let exact_matches: Vec<ForensicsCandidate> =
        candidates.iter().filter(|c| c.exact_match).cloned().collect();
    let closest_candidates: Vec<ForensicsCandidate> = candidates.into_iter().take(6).collect();
    let diagnosis = if exact_matches.len() == 1 {
        format!(
            "Uniquely identified {:?} + {:?} (0¢ error across {} period(s)).",
            exact_matches[0].mode,
            exact_matches[0].residue_policy,
            observed_interest_cents.len()
        )
    } else if !exact_matches.is_empty() {
        format!(
            "{} rounding/residue combinations produce identical cents over {} period(s); add more periods or tie-breaking balances to narrow further.",
            exact_matches.len(),
            observed_interest_cents.len()
        )
    } else {
        format!(
            "No canonical rounding/residue combination matches exactly (closest drift: {}¢ total). Suspect floating-point drift, truncated rate, or mid-loan policy switch.",
            closest_candidates[0].total_abs_delta_cents
        )
    };
    Ok(RoundingForensicsReport {
        observed_interest_cents: observed_interest_cents.to_vec(),
        exact_matches,
        closest_candidates,
        diagnosis,
    })
}
