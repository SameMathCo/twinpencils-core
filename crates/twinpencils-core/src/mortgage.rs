//! Mortgage servicing calculation engine (pure deterministic Rust, zero external deps beyond serde).
//!
//! Covers:
//! - **RESPA aggregate escrow analysis** (12 CFR § 1024.17): 12-month trial balance, max 2-month cushion,
//!   required starting balance, shortage/surplus/deficiency detection, $50 surplus refund rule.
//! - **HPA PMI & FHA MIP schedules** (12 U.S.C. §§ 4901–4902; FHA Handbook 4000.1): 80% borrower-requested
//!   cancellation, 78% automatic termination, midpoint termination cap, and FHA upfront/annual MIP.
//! - **Adjustable-Rate Mortgages (ARMs)** (12 CFR § 1026.19(b)): index + margin + rounding increment,
//!   initial/periodic/lifetime caps (`5/1/5`, `2/2/5`), floor, recast, and optional neg-amort cap recast.
//! - **Temporary rate buydowns** (`2-1`, `3-2-1`, `1-0`): borrower payment vs. note payment and exact
//!   subsidy escrow ledger conservation.
//! - **Mortgage invariant certification**: verifies escrow conservation, HPA threshold ordering, ARM cap
//!   bounds, and buydown subsidy balance conservation.

use crate::calendar::{resolve_rate_millionths, RATE_MILLIONTHS_DENOM};
use crate::date::Ymd;
use crate::fixed_monthly::try_level_payment_cents_millionths;
use crate::rounding::{round_rational, RoundingMode};
use crate::{checked_add_i64, checked_sub_i64, i128_to_i64_checked, MAX_MONETARY_CENTS};
use serde::{Deserialize, Serialize};

// ============================================================================
// 1. RESPA Aggregate Escrow Analysis (12 CFR § 1024.17)
// ============================================================================

/// A scheduled annual escrow disbursement (property tax, hazard insurance, HOA, MIP, etc.).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EscrowDisbursement {
    /// Calendar month `1..=12` (or cycle month relative to `startMonth`, interpreted as calendar month).
    pub month: u32,
    pub amount_cents: i64,
    #[serde(default)]
    pub label: String,
}

/// Input for [`analyze_respa_escrow`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RespaEscrowInput {
    /// Current actual escrow balance at the start of the computation year (may be negative).
    pub starting_balance_cents: i64,
    /// Optional explicit monthly deposit in cents; defaults to `round(annualDisbursements / 12)`.
    #[serde(default)]
    pub monthly_deposit_cents: Option<i64>,
    /// Target cushion in months (`0..=2`, default `2` = 1/6 of annual disbursements per § 1024.17(c)(1)).
    #[serde(default)]
    pub cushion_months: Option<u32>,
    /// First month of the 12-month escrow computation year (`1..=12`, default `1`).
    #[serde(default)]
    pub start_month: Option<u32>,
    /// Scheduled disbursements over the 12-month computation year.
    pub disbursements: Vec<EscrowDisbursement>,
    /// Months to spread any shortage repayment (`1..=60`, default `12`).
    #[serde(default)]
    pub shortage_spread_months: Option<u32>,
    #[serde(default)]
    pub rounding_mode: RoundingMode,
}

/// One month in the 12-month RESPA aggregate escrow projection.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RespaEscrowMonthRow {
    pub step: u32,
    pub month: u32,
    pub trial_balance_cents: i64,
    pub target_balance_cents: i64,
    pub opening_balance_cents: i64,
    pub deposit_cents: i64,
    pub disbursement_cents: i64,
    pub ending_balance_cents: i64,
}

/// Output from [`analyze_respa_escrow`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RespaEscrowReport {
    pub start_month: u32,
    pub cushion_months: u32,
    pub annual_disbursements_cents: i64,
    pub base_monthly_deposit_cents: i64,
    pub target_cushion_cents: i64,
    pub lowest_trial_balance_cents: i64,
    pub required_starting_balance_cents: i64,
    pub actual_starting_balance_cents: i64,
    pub variance_cents: i64,
    pub shortage_cents: i64,
    pub surplus_cents: i64,
    /// What the account is below zero on the day of the analysis: money the servicer has advanced (12 CFR 1024.17(b)).
    pub deficiency_cents: i64,
    /// The lowest balance of the next 12 months with `monthlyDepositCents`. Below zero: the servicer will have to advance money.
    pub lowest_projected_balance_cents: i64,
    /// True when `surplusCents >= 5000` ($50.00 threshold under 12 CFR § 1024.17(f)(2)(i)).
    pub surplus_refund_required: bool,
    pub shortage_monthly_recovery_cents: i64,
    pub recommended_monthly_payment_cents: i64,
    pub months: Vec<RespaEscrowMonthRow>,
}

/// Run a 12-month RESPA aggregate escrow analysis (12 CFR § 1024.17(d)).
pub fn analyze_respa_escrow(input: &RespaEscrowInput) -> Result<RespaEscrowReport, String> {
    let cushion_months = input.cushion_months.unwrap_or(2);
    if cushion_months > 2 {
        return Err("cushionMonths must be 0..=2 (12 CFR § 1024.17(c)(1) 1/6 annual cap)".into());
    }
    let start_month = input.start_month.unwrap_or(1);
    if !(1..=12).contains(&start_month) {
        return Err("startMonth must be 1..=12".into());
    }
    let spread_months = input.shortage_spread_months.unwrap_or(12);
    if !(1..=60).contains(&spread_months) {
        return Err("shortageSpreadMonths must be 1..=60".into());
    }
    if input.starting_balance_cents.abs() > MAX_MONETARY_CENTS {
        return Err(format!("startingBalanceCents exceeds ±{}", MAX_MONETARY_CENTS));
    }

    let mut by_month = [0i64; 13];
    let mut annual_disp = 0i64;
    for d in &input.disbursements {
        if !(1..=12).contains(&d.month) {
            return Err(format!("Disbursement month {} must be 1..=12", d.month));
        }
        if !(0..=MAX_MONETARY_CENTS).contains(&d.amount_cents) {
            return Err(format!("Disbursement amountCents must be 0..={}", MAX_MONETARY_CENTS));
        }
        by_month[d.month as usize] =
            checked_add_i64(by_month[d.month as usize], d.amount_cents, "monthDisbursement")?;
        annual_disp = checked_add_i64(annual_disp, d.amount_cents, "annualDisbursementsCents")?;
    }
    if annual_disp > MAX_MONETARY_CENTS {
        return Err(format!("Total annual disbursements exceed {}", MAX_MONETARY_CENTS));
    }

    let base_monthly = i128_to_i64_checked(
        round_rational(annual_disp as i128, 12, input.rounding_mode),
        "baseMonthlyDepositCents",
    )?;
    let monthly_deposit = match input.monthly_deposit_cents {
        Some(m) => {
            if !(0..=MAX_MONETARY_CENTS).contains(&m) {
                return Err(format!("monthlyDepositCents must be 0..={}", MAX_MONETARY_CENTS));
            }
            m
        }
        None => base_monthly,
    };

    let target_cushion = i128_to_i64_checked(
        round_rational(
            (annual_disp as i128) * (cushion_months as i128),
            12,
            input.rounding_mode,
        ),
        "targetCushionCents",
    )?;

    // Step 1: 12-month aggregate trial balance starting at 0.
    let mut trial_bal = 0i64;
    let mut trial_bals = [0i64; 12];
    let mut lowest_trial = i64::MAX;
    for step in 0..12u32 {
        let m = ((start_month - 1 + step) % 12) + 1;
        let disp = by_month[m as usize];
        trial_bal = checked_sub_i64(
            checked_add_i64(trial_bal, base_monthly, "trialBalance")?,
            disp,
            "trialBalance",
        )?;
        trial_bals[step as usize] = trial_bal;
        if trial_bal < lowest_trial {
            lowest_trial = trial_bal;
        }
    }
    let required_start = checked_sub_i64(target_cushion, lowest_trial, "requiredStartingBalance")?;

    // Step 2: Project actual balance and aggregate target balance across the 12 months.
    let mut actual_bal = input.starting_balance_cents;
    let mut lowest_projected = i64::MAX;
    let mut months = Vec::with_capacity(12);
    for step in 0..12u32 {
        let m = ((start_month - 1 + step) % 12) + 1;
        let disp = by_month[m as usize];
        let opening = actual_bal;
        actual_bal = checked_sub_i64(
            checked_add_i64(opening, monthly_deposit, "escrowEndingBalance")?,
            disp,
            "escrowEndingBalance",
        )?;
        let target_bal =
            checked_add_i64(trial_bals[step as usize], required_start, "targetBalance")?;
        lowest_projected = lowest_projected.min(actual_bal);
        months.push(RespaEscrowMonthRow {
            step: step + 1,
            month: m,
            trial_balance_cents: trial_bals[step as usize],
            target_balance_cents: target_bal,
            opening_balance_cents: opening,
            deposit_cents: monthly_deposit,
            disbursement_cents: disp,
            ending_balance_cents: actual_bal,
        });
    }

    let variance = checked_sub_i64(
        input.starting_balance_cents,
        required_start,
        "escrowVarianceCents",
    )?;
    let shortage = (-variance).max(0);
    let surplus = variance.max(0);
    let shortage_recovery = if shortage > 0 {
        i128_to_i64_checked(
            round_rational(shortage as i128, spread_months as i128, input.rounding_mode),
            "shortageMonthlyRecoveryCents",
        )?
    } else {
        0
    };
    let recommended = checked_add_i64(base_monthly, shortage_recovery, "recommendedMonthlyPayment")?;

    Ok(RespaEscrowReport {
        start_month,
        cushion_months,
        annual_disbursements_cents: annual_disp,
        base_monthly_deposit_cents: base_monthly,
        target_cushion_cents: target_cushion,
        lowest_trial_balance_cents: lowest_trial,
        required_starting_balance_cents: required_start,
        actual_starting_balance_cents: input.starting_balance_cents,
        variance_cents: variance,
        shortage_cents: shortage,
        surplus_cents: surplus,
        deficiency_cents: (-input.starting_balance_cents).max(0),
        lowest_projected_balance_cents: lowest_projected,
        surplus_refund_required: surplus >= 5_000,
        shortage_monthly_recovery_cents: shortage_recovery,
        recommended_monthly_payment_cents: recommended,
        months,
    })
}

// ============================================================================
// 2. HPA PMI Cancellation & FHA MIP Schedule (12 U.S.C. §§ 4901–4902)
// ============================================================================

/// Mortgage insurance program type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PmiType {
    /// Conventional borrower-paid PMI governed by the Homeowners Protection Act (HPA, 12 U.S.C. § 4902).
    #[default]
    BorrowerPaidConventional,
    /// FHA Mortgage Insurance Premium (upfront + annual MIP; life-of-loan when LTV > 90%, else 11 years).
    FhaMip,
}

/// Input for [`evaluate_pmi_schedule`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PmiScheduleInput {
    pub start_date: String,
    pub original_property_value_cents: i64,
    pub original_loan_amount_cents: i64,
    #[serde(default = "crate::calendar::rate_not_given", skip_serializing_if = "crate::calendar::is_rate_not_given")]
    pub annual_rate_bps: i64,
    #[serde(default)]
    pub annual_rate_pct: Option<f64>,
    pub term_months: u32,
    pub pmi_annual_rate_bps: i64,
    #[serde(default)]
    pub pmi_type: PmiType,
    /// Upfront FHA MIP in basis points (defaults to `175` = `1.75%` when `pmiType == FHA_MIP`).
    #[serde(default)]
    pub fha_upfront_mip_bps: Option<i64>,
    #[serde(default)]
    pub rounding_mode: RoundingMode,
}

/// One scheduled period in [`PmiScheduleReport`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PmiPeriodRow {
    pub period: u32,
    pub due_date: String,
    pub opening_balance_cents: i64,
    pub closing_balance_cents: i64,
    pub ltv_bps: i64,
    pub pmi_active: bool,
    pub monthly_pmi_cents: i64,
}

/// Output from [`evaluate_pmi_schedule`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PmiScheduleReport {
    pub pmi_type: PmiType,
    pub original_ltv_bps: i64,
    pub upfront_mip_cents: i64,
    pub borrower_request_80_period: Option<u32>,
    pub borrower_request_80_date: Option<String>,
    pub auto_termination_78_period: Option<u32>,
    pub auto_termination_78_date: Option<String>,
    pub midpoint_period: u32,
    pub effective_auto_termination_period: Option<u32>,
    pub effective_auto_termination_date: Option<String>,
    pub life_of_loan_mip: bool,
    pub total_pmi_paid_cents: i64,
    pub periods: Vec<PmiPeriodRow>,
}

/// Evaluate HPA PMI cancellation dates (80%/78%/midpoint) or FHA MIP schedule.
pub fn evaluate_pmi_schedule(input: &PmiScheduleInput) -> Result<PmiScheduleReport, String> {
    let start = Ymd::parse(&input.start_date)
        .ok_or_else(|| format!("Invalid startDate: {}", input.start_date))?;
    if !(1..=MAX_MONETARY_CENTS).contains(&input.original_property_value_cents) {
        return Err(format!("originalPropertyValueCents must be 1..={}", MAX_MONETARY_CENTS));
    }
    if !(1..=MAX_MONETARY_CENTS).contains(&input.original_loan_amount_cents) {
        return Err(format!("originalLoanAmountCents must be 1..={}", MAX_MONETARY_CENTS));
    }
    if !(1..=480).contains(&input.term_months) {
        return Err("termMonths must be 1..=480".into());
    }
    if !(0..=1_000).contains(&input.pmi_annual_rate_bps) {
        return Err("pmiAnnualRateBps must be 0..=1000".into());
    }
    let rate_m = resolve_rate_millionths(input.annual_rate_bps, input.annual_rate_pct)?;
    let pmt = try_level_payment_cents_millionths(
        input.original_loan_amount_cents,
        rate_m,
        input.term_months,
    )?;

    let prop_val = input.original_property_value_cents as i128;
    let orig_loan = input.original_loan_amount_cents as i128;
    let orig_gt_90 = orig_loan * 100 > prop_val * 90;
    let orig_gt_80 = orig_loan * 100 > prop_val * 80;
    let orig_ltv_bps = i128_to_i64_checked(
        round_rational(
            orig_loan * 10_000,
            prop_val,
            input.rounding_mode,
        ),
        "originalLtvBps",
    )?;

    let upfront_mip_cents = match input.pmi_type {
        PmiType::BorrowerPaidConventional => 0,
        PmiType::FhaMip => {
            let bps = input.fha_upfront_mip_bps.unwrap_or(175);
            if !(0..=1_000).contains(&bps) {
                return Err("fhaUpfrontMipBps must be 0..=1000".into());
            }
            i128_to_i64_checked(
                round_rational(
                    (input.original_loan_amount_cents as i128) * (bps as i128),
                    10_000,
                    input.rounding_mode,
                ),
                "upfrontMipCents",
            )?
        }
    };

    let midpoint_period = input.term_months.div_ceil(2);
    let life_of_loan_mip = input.pmi_type == PmiType::FhaMip && orig_gt_90;
    let fha_11yr_cap = input.term_months.min(132);

    // Precompute conventional monthly PMI amount (level on original principal per HPA norm).
    let conv_monthly_pmi = i128_to_i64_checked(
        round_rational(
            (input.original_loan_amount_cents as i128) * (input.pmi_annual_rate_bps as i128),
            10_000 * 12,
            input.rounding_mode,
        ),
        "monthlyPmiCents",
    )?;

    let mut bal = input.original_loan_amount_cents;
    let mut req_80: Option<(u32, String)> = None;
    let mut auto_78: Option<(u32, String)> = None;
    let mut total_pmi = 0i64;
    let mut periods = Vec::with_capacity(input.term_months as usize);
    let mut fha_monthly_mip = 0i64;
    let principal_in = |p: u32, opening: i64| -> Result<i64, String> {
        let interest = i128_to_i64_checked(
            round_rational(
                (opening as i128) * (rate_m as i128),
                RATE_MILLIONTHS_DENOM * 12,
                input.rounding_mode,
            ),
            "pmiInterest",
        )?;
        Ok(if p == input.term_months { opening } else { (pmt - interest).clamp(0, opening) })
    };

    for p in 1..=input.term_months {
        let due_date = start.add_months(p as i32, Some(start.day)).to_iso();
        if input.pmi_type == PmiType::FhaMip && (p - 1) % 12 == 0 {
            // 24 CFR 203.284(g) and HUD's "Monthly (Periodic) Mortgage Insurance Premium Calculation": the average of the balances
            // the months of this loan year start with, times the annual rate, rounded to a cent; a twelfth of it every month.
            let last = (p + 11).min(input.term_months);
            let (mut b, mut sum) = (bal, 0i128);
            for q in p..=last {
                sum += b as i128;
                b -= principal_in(q, b)?;
            }
            let annual = round_rational(
                sum * (input.pmi_annual_rate_bps as i128),
                10_000 * ((last - p + 1) as i128),
                input.rounding_mode,
            );
            fha_monthly_mip =
                i128_to_i64_checked(round_rational(annual, 12, input.rounding_mode), "fhaMonthlyMip")?;
        }
        let opening = bal;
        let prin = principal_in(p, opening)?;
        let closing = (opening - prin).max(0);
        bal = closing;

        let ltv_bps = i128_to_i64_checked(
            round_rational((closing as i128) * 10_000, prop_val, input.rounding_mode),
            "ltvBps",
        )?;

        if req_80.is_none() && (closing as i128) * 100 <= prop_val * 80 {
            req_80 = Some((p, due_date.clone()));
        }
        if auto_78.is_none() && (closing as i128) * 100 <= prop_val * 78 {
            auto_78 = Some((p, due_date.clone()));
        }

        let (pmi_active, monthly_pmi) = match input.pmi_type {
            PmiType::BorrowerPaidConventional => {
                // Remains active until the period after reaching 78% or midpoint (whichever first).
                let stop_at = auto_78.as_ref().map(|(x, _)| *x);
                let active = orig_gt_80
                    && p <= midpoint_period
                    && stop_at.is_none_or(|sp| p <= sp);
                (active, if active { conv_monthly_pmi } else { 0 })
            }
            PmiType::FhaMip => {
                let active = life_of_loan_mip || p <= fha_11yr_cap;
                (active, if active { fha_monthly_mip } else { 0 })
            }
        };
        total_pmi = checked_add_i64(total_pmi, monthly_pmi, "totalPmiPaidCents")?;

        periods.push(PmiPeriodRow {
            period: p,
            due_date,
            opening_balance_cents: opening,
            closing_balance_cents: closing,
            ltv_bps,
            pmi_active,
            monthly_pmi_cents: monthly_pmi,
        });
    }

    let eff_auto = match input.pmi_type {
        PmiType::BorrowerPaidConventional => {
            if !orig_gt_80 {
                None
            } else {
                let p_num = auto_78.as_ref().map(|(x, _)| *x).unwrap_or(input.term_months).min(midpoint_period);
                let date = periods.get((p_num - 1) as usize).map(|r| r.due_date.clone());
                date.map(|d| (p_num, d))
            }
        }
        PmiType::FhaMip => {
            if life_of_loan_mip {
                None
            } else {
                periods
                    .get((fha_11yr_cap - 1) as usize)
                    .map(|r| (fha_11yr_cap, r.due_date.clone()))
            }
        }
    };

    Ok(PmiScheduleReport {
        pmi_type: input.pmi_type,
        original_ltv_bps: orig_ltv_bps,
        upfront_mip_cents,
        borrower_request_80_period: req_80.as_ref().map(|(p, _)| *p),
        borrower_request_80_date: req_80.map(|(_, d)| d),
        auto_termination_78_period: auto_78.as_ref().map(|(p, _)| *p),
        auto_termination_78_date: auto_78.map(|(_, d)| d),
        midpoint_period,
        effective_auto_termination_period: eff_auto.as_ref().map(|(p, _)| *p),
        effective_auto_termination_date: eff_auto.map(|(_, d)| d),
        life_of_loan_mip,
        total_pmi_paid_cents: total_pmi,
        periods,
    })
}

// ============================================================================
// 3. Adjustable-Rate Mortgage (ARM) with Caps & Neg-Amort Recast
// ============================================================================

/// Index observation effective on a given ARM reset period (1-indexed).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArmIndexObservation {
    pub effective_period: u32,
    pub index_bps: i64,
}

/// Input for [`evaluate_arm_schedule`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArmScheduleInput {
    pub start_date: String,
    pub principal_cents: i64,
    pub term_months: u32,
    #[serde(default = "crate::calendar::rate_not_given", skip_serializing_if = "crate::calendar::is_rate_not_given")]
    pub initial_annual_rate_bps: i64,
    #[serde(default)]
    pub initial_annual_rate_pct: Option<f64>,
    /// Number of initial fixed-rate monthly periods (e.g., `60` for a 5/1 ARM, `84` for a 7/1 ARM).
    pub fixed_periods: u32,
    /// Months between subsequent resets (e.g., `12` for annual, `6` for semi-annual SOFR ARMs).
    pub adjustment_interval_periods: u32,
    pub margin_bps: i64,
    #[serde(default)]
    pub index_rates_bps: Vec<ArmIndexObservation>,
    /// Maximum rate change at the first adjustment in bps (e.g., `500` = 5% in `5/1/5`, `200` = 2% in `2/2/5`).
    pub initial_cap_bps: i64,
    /// Maximum rate change at each subsequent adjustment in bps (e.g., `100` in `5/1/5`, `200` in `2/2/5`).
    pub periodic_cap_bps: i64,
    /// Maximum total increase above the initial rate over the life of the loan in bps.
    pub lifetime_cap_bps: i64,
    /// Minimum rate allowed over the life of the loan in bps (often equals `marginBps` or `0`).
    #[serde(default)]
    pub lifetime_floor_bps: i64,
    /// Optional rounding increment in percent (e.g., `0.125` = nearest 1/8% per FNMA/FHLMC note).
    #[serde(default)]
    pub rate_rounding_increment_pct: Option<f64>,
    /// Optional payment-change cap in bps per reset (option ARM); triggers neg-amort when below interest-only.
    #[serde(default)]
    pub payment_cap_bps: Option<i64>,
    /// Optional negative-amortization cap as percent of original principal (e.g., `110` or `115`).
    #[serde(default)]
    pub neg_amort_cap_pct: Option<u32>,
    #[serde(default)]
    pub rounding_mode: RoundingMode,
}

/// One period in [`ArmScheduleReport`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArmPeriodRow {
    pub period: u32,
    pub due_date: String,
    pub annual_rate_bps: i64,
    /// Exact rate charged for this period, in percent (`annualRateBps` is rounded to whole bps, #288).
    pub annual_rate_pct: f64,
    pub is_reset: bool,
    pub recast_reason: Option<String>,
    pub opening_balance_cents: i64,
    pub interest_cents: i64,
    pub principal_cents: i64,
    pub payment_cents: i64,
    pub closing_balance_cents: i64,
}

/// Output from [`evaluate_arm_schedule`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArmScheduleReport {
    pub initial_annual_rate_bps: i64,
    pub lifetime_ceiling_bps: i64,
    pub lifetime_floor_bps: i64,
    pub total_interest_cents: i64,
    pub total_payment_cents: i64,
    pub max_rate_bps: i64,
    pub min_rate_bps: i64,
    pub peak_balance_cents: i64,
    pub neg_amort_recast_periods: Vec<u32>,
    pub periods: Vec<ArmPeriodRow>,
}

/// Rounds a rate in millionths (5.125% = 51_250) so increments like 0.125% survive (#288).
fn round_rate_to_increment(raw_m: i64, increment_pct: Option<f64>) -> Result<i64, String> {
    let Some(inc_pct) = increment_pct else {
        return Ok(raw_m);
    };
    if !inc_pct.is_finite() || inc_pct <= 0.0 || inc_pct > 5.0 {
        return Err("rateRoundingIncrementPct must be finite and in (0, 5]".into());
    }
    let inc_m = (inc_pct * 10_000.0).round() as i128;
    if inc_m <= 0 {
        return Err("rateRoundingIncrementPct rounded to zero millionths".into());
    }
    let rounded_m = round_rational(raw_m as i128, inc_m, RoundingMode::RoundHalfUp) * inc_m;
    i128_to_i64_checked(rounded_m, "roundedArmRate")
}

/// Evaluate an Adjustable-Rate Mortgage schedule with caps, floor, rounding, and optional neg-amort recast.
pub fn evaluate_arm_schedule(input: &ArmScheduleInput) -> Result<ArmScheduleReport, String> {
    let start = Ymd::parse(&input.start_date)
        .ok_or_else(|| format!("Invalid startDate: {}", input.start_date))?;
    if !(1..=MAX_MONETARY_CENTS).contains(&input.principal_cents) {
        return Err(format!("principalCents must be 1..={}", MAX_MONETARY_CENTS));
    }
    if !(1..=480).contains(&input.term_months) {
        return Err("termMonths must be 1..=480".into());
    }
    if input.adjustment_interval_periods == 0 || input.adjustment_interval_periods > 120 {
        return Err("adjustmentIntervalPeriods must be 1..=120".into());
    }
    if !(0..=5_000).contains(&input.margin_bps) {
        return Err("marginBps must be 0..=5000".into());
    }
    if input.initial_cap_bps < 0 || input.periodic_cap_bps < 0 || input.lifetime_cap_bps < 0 {
        return Err("ARM caps must be non-negative".into());
    }
    if input.lifetime_floor_bps < 0 {
        return Err("lifetimeFloorBps must be non-negative".into());
    }
    if let Some(pct) = input.neg_amort_cap_pct {
        if !(100..=200).contains(&pct) {
            return Err("negAmortCapPct must be 100..=200".into());
        }
    }

    let init_m = resolve_rate_millionths(input.initial_annual_rate_bps, input.initial_annual_rate_pct)?;
    // Keep rates in millionths (5.125% = 51_250); `*Bps` fields are rounded copies (#288).
    let to_bps = |m: i64| -> i64 {
        round_rational(m as i128, 100, RoundingMode::RoundHalfUp) as i64
    };
    let life_cap_m = i128_to_i64_checked((input.lifetime_cap_bps as i128) * 100, "lifetimeCapM")?;
    let ceiling_m = checked_add_i64(init_m, life_cap_m, "lifetimeCeilingM")?;
    let floor_m = i128_to_i64_checked((input.lifetime_floor_bps as i128) * 100, "lifetimeFloorM")?
        .min(ceiling_m);

    let neg_amort_limit = input
        .neg_amort_cap_pct
        .map(|pct| ((input.principal_cents as i128) * (pct as i128)) / 100)
        .map(|v| i128_to_i64_checked(v, "negAmortLimitCents"))
        .transpose()?;

    let mut obs: Vec<(u32, i64)> = input
        .index_rates_bps
        .iter()
        .map(|o| (o.effective_period, o.index_bps))
        .collect();
    obs.sort_by_key(|&(p, _)| p);

    let mut cur_m = init_m;
    let mut cur_pmt = try_level_payment_cents_millionths(input.principal_cents, cur_m, input.term_months)?;
    let mut bal = input.principal_cents;
    let mut total_int = 0i64;
    let mut total_pmt = 0i64;
    let mut max_m = cur_m;
    let mut min_m = cur_m;
    let mut peak_bal = bal;
    let mut resets_done = 0u32;
    let mut neg_amort_recast_periods = Vec::new();
    let mut periods = Vec::with_capacity(input.term_months as usize);

    for p in 1..=input.term_months {
        let due_date = start.add_months(p as i32, Some(start.day)).to_iso();
        let is_reset = p > input.fixed_periods
            && (p - input.fixed_periods - 1) % input.adjustment_interval_periods == 0;
        let mut recast_reason = None;

        if is_reset {
            let margin_m = i128_to_i64_checked((input.margin_bps as i128) * 100, "armMarginM")?;
            let idx_m = obs
                .iter()
                .rev()
                .find(|&&(ep, _)| ep <= p)
                .map(|&(_, b)| i128_to_i64_checked((b as i128) * 100, "armIndexM"))
                .transpose()?
                .unwrap_or(cur_m.saturating_sub(margin_m));
            let fully_indexed = round_rate_to_increment(
                checked_add_i64(idx_m, margin_m, "armFullyIndexedM")?,
                input.rate_rounding_increment_pct,
            )?;
            let step_cap = if resets_done == 0 {
                input.initial_cap_bps
            } else {
                input.periodic_cap_bps
            };
            let step_m = i128_to_i64_checked((step_cap as i128) * 100, "armStepCapM")?;
            let lo = cur_m.saturating_sub(step_m).max(floor_m);
            let hi = cur_m.saturating_add(step_m).min(ceiling_m);
            cur_m = fully_indexed.clamp(lo, hi);
            resets_done += 1;

            let rem_term = input.term_months - p + 1;
            let full_recast_pmt = try_level_payment_cents_millionths(bal, cur_m, rem_term)?;
            if let Some(pcap) = input.payment_cap_bps {
                let cap_up = i128_to_i64_checked(
                    round_rational(
                        (cur_pmt as i128) * (10_000 + pcap as i128),
                        10_000,
                        input.rounding_mode,
                    ),
                    "paymentCapUp",
                )?;
                cur_pmt = full_recast_pmt.min(cap_up);
                recast_reason = Some("PAYMENT_CAP_RESET".into());
            } else {
                cur_pmt = full_recast_pmt;
                recast_reason = Some("SCHEDULED_RATE_RESET".into());
            }
        }

        max_m = max_m.max(cur_m);
        min_m = min_m.min(cur_m);

        let opening = bal;
        let interest = i128_to_i64_checked(
            round_rational(
                (opening as i128) * (cur_m as i128),
                1_000_000 * 12,
                input.rounding_mode,
            ),
            "armInterestCents",
        )?;

        let (payment, prin, closing) = if p == input.term_months {
            let pay = checked_add_i64(opening, interest, "armFinalPayment")?;
            (pay, opening, 0)
        } else {
            let mut pay = cur_pmt;
            let mut next_bal = checked_sub_i64(
                checked_add_i64(opening, interest, "armAccrued")?,
                pay,
                "armClosing",
            )?;
            // Negative-amortization cap recast check
            if let Some(limit) = neg_amort_limit {
                if next_bal > limit {
                    let rem_term = input.term_months - p + 1;
                    pay = try_level_payment_cents_millionths(opening, cur_m, rem_term)?;
                    cur_pmt = pay;
                    next_bal = checked_sub_i64(
                        checked_add_i64(opening, interest, "armRecastAccrued")?,
                        pay,
                        "armRecastClosing",
                    )?;
                    recast_reason = Some("NEG_AMORT_CAP_RECAST".into());
                    neg_amort_recast_periods.push(p);
                }
            }
            if next_bal < 0 {
                let actual_pay = checked_add_i64(opening, interest, "armPayoff")?;
                (actual_pay, opening, 0)
            } else {
                (pay, opening - next_bal, next_bal)
            }
        };

        bal = closing;
        if bal > peak_bal {
            peak_bal = bal;
        }
        total_int = checked_add_i64(total_int, interest, "armTotalInterest")?;
        total_pmt = checked_add_i64(total_pmt, payment, "armTotalPayment")?;

        periods.push(ArmPeriodRow {
            period: p,
            due_date,
            annual_rate_bps: to_bps(cur_m),
            annual_rate_pct: cur_m as f64 / 10_000.0,
            is_reset,
            recast_reason,
            opening_balance_cents: opening,
            interest_cents: interest,
            principal_cents: prin,
            payment_cents: payment,
            closing_balance_cents: closing,
        });
    }

    Ok(ArmScheduleReport {
        initial_annual_rate_bps: to_bps(init_m),
        lifetime_ceiling_bps: to_bps(ceiling_m),
        lifetime_floor_bps: to_bps(floor_m),
        total_interest_cents: total_int,
        total_payment_cents: total_pmt,
        max_rate_bps: to_bps(max_m),
        min_rate_bps: to_bps(min_m),
        peak_balance_cents: peak_bal,
        neg_amort_recast_periods,
        periods,
    })
}

// ============================================================================
// 4. Temporary Rate Buydowns (2-1, 3-2-1, 1-0) with Subsidy Escrow Ledger
// ============================================================================

/// Input for [`evaluate_buydown_schedule`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuydownScheduleInput {
    pub start_date: String,
    pub principal_cents: i64,
    pub term_months: u32,
    #[serde(default = "crate::calendar::rate_not_given", skip_serializing_if = "crate::calendar::is_rate_not_given")]
    pub note_annual_rate_bps: i64,
    #[serde(default)]
    pub note_annual_rate_pct: Option<f64>,
    /// Rate reduction in bps for each buydown year (e.g., `[200, 100]` for a `2-1` buydown).
    pub yearly_reductions_bps: Vec<i64>,
    #[serde(default)]
    pub rounding_mode: RoundingMode,
}

/// One period in [`BuydownScheduleReport`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuydownPeriodRow {
    pub period: u32,
    pub due_date: String,
    pub note_rate_bps: i64,
    pub effective_rate_bps: i64,
    pub note_payment_cents: i64,
    pub borrower_payment_cents: i64,
    pub subsidy_draw_cents: i64,
    pub subsidy_balance_after_cents: i64,
}

/// Output from [`evaluate_buydown_schedule`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuydownScheduleReport {
    pub note_annual_rate_bps: i64,
    pub note_monthly_payment_cents: i64,
    pub total_subsidy_escrow_cents: i64,
    pub total_borrower_payments_cents: i64,
    pub total_note_payments_cents: i64,
    pub ending_subsidy_balance_cents: i64,
    pub periods: Vec<BuydownPeriodRow>,
}

/// Evaluate a temporary mortgage rate buydown (`2-1`, `3-2-1`, `1-0`) and exact subsidy escrow ledger.
pub fn evaluate_buydown_schedule(
    input: &BuydownScheduleInput,
) -> Result<BuydownScheduleReport, String> {
    let start = Ymd::parse(&input.start_date)
        .ok_or_else(|| format!("Invalid startDate: {}", input.start_date))?;
    if !(1..=MAX_MONETARY_CENTS).contains(&input.principal_cents) {
        return Err(format!("principalCents must be 1..={}", MAX_MONETARY_CENTS));
    }
    if !(1..=480).contains(&input.term_months) {
        return Err("termMonths must be 1..=480".into());
    }
    if input.yearly_reductions_bps.is_empty() || input.yearly_reductions_bps.len() > 10 {
        return Err("yearlyReductionsBps must contain 1..=10 annual tiers".into());
    }
    let note_m = resolve_rate_millionths(input.note_annual_rate_bps, input.note_annual_rate_pct)?;
    let note_bps = i128_to_i64_checked(
        round_rational(note_m as i128, 100, RoundingMode::RoundHalfUp),
        "noteRateBps",
    )?;
    let note_pmt =
        try_level_payment_cents_millionths(input.principal_cents, note_m, input.term_months)?;

    let mut raw_rows: Vec<(u32, String, i64, i64, i64)> =
        Vec::with_capacity(input.term_months as usize);
    let mut total_subsidy = 0i64;
    let mut total_borrower = 0i64;
    let mut total_note = 0i64;

    for p in 1..=input.term_months {
        let due_date = start.add_months(p as i32, Some(start.day)).to_iso();
        let yr = ((p - 1) / 12) as usize;
        let red_bps = input.yearly_reductions_bps.get(yr).copied().unwrap_or(0);
        if !(0..=2_000).contains(&red_bps) {
            return Err("yearlyReductionsBps entries must be 0..=2000".into());
        }
        let eff_m = (note_m - red_bps * 100).max(0);
        let eff_bps = (note_bps - red_bps).max(0);
        let borrower_pmt = if red_bps == 0 {
            note_pmt
        } else {
            try_level_payment_cents_millionths(input.principal_cents, eff_m, input.term_months)?
                .min(note_pmt)
        };
        let subsidy = (note_pmt - borrower_pmt).max(0);
        total_subsidy = checked_add_i64(total_subsidy, subsidy, "totalSubsidyEscrow")?;
        total_borrower = checked_add_i64(total_borrower, borrower_pmt, "totalBorrowerPayments")?;
        total_note = checked_add_i64(total_note, note_pmt, "totalNotePayments")?;
        raw_rows.push((p, due_date, eff_bps, borrower_pmt, subsidy));
    }

    let mut sub_bal = total_subsidy;
    let mut periods = Vec::with_capacity(raw_rows.len());
    for (p, due_date, eff_bps, borrower_pmt, subsidy) in raw_rows {
        sub_bal = checked_sub_i64(sub_bal, subsidy, "subsidyBalanceAfter")?;
        periods.push(BuydownPeriodRow {
            period: p,
            due_date,
            note_rate_bps: note_bps,
            effective_rate_bps: eff_bps,
            note_payment_cents: note_pmt,
            borrower_payment_cents: borrower_pmt,
            subsidy_draw_cents: subsidy,
            subsidy_balance_after_cents: sub_bal,
        });
    }

    Ok(BuydownScheduleReport {
        note_annual_rate_bps: note_bps,
        note_monthly_payment_cents: note_pmt,
        total_subsidy_escrow_cents: total_subsidy,
        total_borrower_payments_cents: total_borrower,
        total_note_payments_cents: total_note,
        ending_subsidy_balance_cents: sub_bal,
        periods,
    })
}

// ============================================================================
// 5. Mortgage Servicing Certification
// ============================================================================

/// One invariant check inside [`MortgageCertificationReport`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MortgageInvariantCheck {
    pub id: String,
    pub passed: bool,
    pub detail: String,
}

/// Input for [`certify_mortgage_servicing`]. Supply at least one module.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MortgageCertificationInput {
    #[serde(default)]
    pub escrow: Option<RespaEscrowInput>,
    #[serde(default)]
    pub pmi: Option<PmiScheduleInput>,
    #[serde(default)]
    pub arm: Option<ArmScheduleInput>,
    #[serde(default)]
    pub buydown: Option<BuydownScheduleInput>,
}

/// Output from [`certify_mortgage_servicing`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MortgageCertificationReport {
    pub status: String,
    pub all_invariants_proved: bool,
    pub invariants: Vec<MortgageInvariantCheck>,
}

/// Independently verify conservation and regulatory bounds across mortgage modules.
pub fn certify_mortgage_servicing(
    input: &MortgageCertificationInput,
) -> Result<MortgageCertificationReport, String> {
    if input.escrow.is_none()
        && input.pmi.is_none()
        && input.arm.is_none()
        && input.buydown.is_none()
    {
        return Err("Provide at least one mortgage section (escrow, pmi, arm, or buydown)".into());
    }

    let mut invariants = Vec::new();

    if let Some(ref esc) = input.escrow {
        let rep = analyze_respa_escrow(esc)?;
        let rows_ok = rep.months.iter().all(|m| {
            m.opening_balance_cents + m.deposit_cents - m.disbursement_cents
                == m.ending_balance_cents
        });
        let total_dep: i64 = rep.months.iter().map(|m| m.deposit_cents).sum();
        let total_disp: i64 = rep.months.iter().map(|m| m.disbursement_cents).sum();
        let end_ok = rep
            .months
            .last()
            .is_some_and(|l| rep.actual_starting_balance_cents + total_dep - total_disp == l.ending_balance_cents);
        let cushion_ok = rep.cushion_months <= 2;
        let low_ok = rep
            .months
            .iter()
            .map(|m| m.ending_balance_cents)
            .min()
            .is_some_and(|m| m == rep.lowest_projected_balance_cents);
        let def_ok = rep.deficiency_cents == (-rep.actual_starting_balance_cents).max(0);
        let passed = rows_ok && end_ok && cushion_ok && low_ok && def_ok;
        invariants.push(MortgageInvariantCheck {
            id: "INV_RESPA_ESCROW_CONSERVATION".into(),
            passed,
            detail: format!("rows_ok={rows_ok}, end_ok={end_ok}, cushion_months={}, low_ok={low_ok}, def_ok={def_ok}", rep.cushion_months),
        });
    }

    if let Some(ref pmi) = input.pmi {
        let rep = evaluate_pmi_schedule(pmi)?;
        let mono = rep
            .periods
            .iter()
            .all(|r| r.closing_balance_cents <= r.opening_balance_cents);
        let order_ok = match (rep.borrower_request_80_period, rep.auto_termination_78_period) {
            (Some(p80), Some(p78)) => p80 <= p78,
            _ => true,
        };
        let end_zero = rep.periods.last().is_some_and(|r| r.closing_balance_cents == 0);
        let prop_v = pmi.original_property_value_cents as i128;
        let loan_v = pmi.original_loan_amount_cents as i128;
        let orig_gt_90 = loan_v * 100 > prop_v * 90;
        let orig_gt_80 = loan_v * 100 > prop_v * 80;
        let total_ok = rep
            .periods
            .iter()
            .map(|r| r.monthly_pmi_cents as i128)
            .sum::<i128>()
            == rep.total_pmi_paid_cents as i128;
        let thresh_ok = match pmi.pmi_type {
            PmiType::FhaMip => {
                rep.life_of_loan_mip == orig_gt_90
                    && rep.periods.iter().all(|r| {
                        let exp_active = orig_gt_90 || r.period <= pmi.term_months.min(132);
                        r.pmi_active == exp_active
                    })
            }
            PmiType::BorrowerPaidConventional => {
                if !orig_gt_80 {
                    rep.effective_auto_termination_period.is_none()
                        && rep.periods.iter().all(|r| !r.pmi_active && r.monthly_pmi_cents == 0)
                } else {
                    rep.periods.first().is_some_and(|r| r.pmi_active)
                        && rep.effective_auto_termination_period.is_some()
                }
            }
        };
        let passed = mono && order_ok && end_zero && total_ok && thresh_ok;
        invariants.push(MortgageInvariantCheck {
            id: "INV_HPA_PMI_THRESHOLDS".into(),
            passed,
            detail: format!("mono={mono}, order_80_le_78={order_ok}, end_zero={end_zero}, total_ok={total_ok}, thresh_ok={thresh_ok}"),
        });
    }

    if let Some(ref arm) = input.arm {
        let rep = evaluate_arm_schedule(arm)?;
        let bounds_ok = rep
            .periods
            .iter()
            .all(|r| r.annual_rate_bps >= rep.lifetime_floor_bps && r.annual_rate_bps <= rep.lifetime_ceiling_bps);
        let end_zero = rep.periods.last().is_some_and(|r| r.closing_balance_cents == 0);
        let roll_ok = rep
            .periods
            .iter()
            .all(|r| r.opening_balance_cents + r.interest_cents - r.payment_cents == r.closing_balance_cents);
        let passed = bounds_ok && end_zero && roll_ok;
        invariants.push(MortgageInvariantCheck {
            id: "INV_ARM_CAP_BOUNDS".into(),
            passed,
            detail: format!("bounds_ok={bounds_ok}, end_zero={end_zero}, roll_ok={roll_ok}"),
        });
    }

    if let Some(ref bd) = input.buydown {
        let rep = evaluate_buydown_schedule(bd)?;
        let sum_ok = rep
            .periods
            .iter()
            .all(|r| r.borrower_payment_cents + r.subsidy_draw_cents == r.note_payment_cents);
        let sub_sum: i64 = rep.periods.iter().map(|r| r.subsidy_draw_cents).sum();
        let zero_end = rep.ending_subsidy_balance_cents == 0 && sub_sum == rep.total_subsidy_escrow_cents;
        let passed = sum_ok && zero_end;
        invariants.push(MortgageInvariantCheck {
            id: "INV_BUYDOWN_SUBSIDY_CONSERVATION".into(),
            passed,
            detail: format!("sum_ok={sum_ok}, zero_end={zero_end}"),
        });
    }

    let all_ok = invariants.iter().all(|c| c.passed);
    Ok(MortgageCertificationReport {
        status: if all_ok {
            "CERTIFIED".into()
        } else {
            "INVARIANT_FAILED".into()
        },
        all_invariants_proved: all_ok,
        invariants,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_escrow(start_bal: i64) -> RespaEscrowInput {
        RespaEscrowInput {
            starting_balance_cents: start_bal,
            monthly_deposit_cents: None,
            cushion_months: Some(2),
            start_month: Some(1),
            disbursements: vec![
                EscrowDisbursement { month: 6, amount_cents: 180_000, label: "Tax H1".into() },
                EscrowDisbursement { month: 12, amount_cents: 180_000, label: "Tax H2".into() },
            ],
            shortage_spread_months: Some(12),
            rounding_mode: RoundingMode::RoundHalfUp,
        }
    }

    #[test]
    fn respa_escrow_shortage_surplus_and_cushion_cap() {
        // $3,600/yr = $300/mo, cushion = $600; June tax hits trial -$0 -> lowest trial = $0 -> required start = $600
        let exact = analyze_respa_escrow(&sample_escrow(60_000)).unwrap();
        assert_eq!(exact.annual_disbursements_cents, 360_000);
        assert_eq!(exact.base_monthly_deposit_cents, 30_000);
        assert_eq!(exact.target_cushion_cents, 60_000);
        assert_eq!(exact.required_starting_balance_cents, 60_000);
        assert_eq!(exact.variance_cents, 0);
        assert_eq!(exact.shortage_cents, 0);
        assert!(!exact.surplus_refund_required);

        let short = analyze_respa_escrow(&sample_escrow(30_000)).unwrap();
        assert_eq!(short.shortage_cents, 30_000);
        assert_eq!(short.shortage_monthly_recovery_cents, 2_500);
        assert_eq!(short.recommended_monthly_payment_cents, 32_500);

        let surplus = analyze_respa_escrow(&sample_escrow(70_000)).unwrap();
        assert_eq!(surplus.surplus_cents, 10_000);
        assert!(surplus.surplus_refund_required);

        let mut bad = sample_escrow(60_000);
        bad.cushion_months = Some(3);
        assert!(analyze_respa_escrow(&bad).is_err());
    }

    #[test]
    fn hpa_pmi_and_fha_mip_schedules() {
        let pmi = evaluate_pmi_schedule(&PmiScheduleInput {
            start_date: "2026-01-01".into(),
            original_property_value_cents: 50_000_000, // $500k
            original_loan_amount_cents: 45_000_000,    // $450k (90% LTV)
            annual_rate_bps: 650,
            annual_rate_pct: None,
            term_months: 360,
            pmi_annual_rate_bps: 50,
            pmi_type: PmiType::BorrowerPaidConventional,
            fha_upfront_mip_bps: None,
            rounding_mode: RoundingMode::RoundHalfUp,
        })
        .unwrap();
        assert_eq!(pmi.original_ltv_bps, 9_000);
        let p80 = pmi.borrower_request_80_period.unwrap();
        let p78 = pmi.auto_termination_78_period.unwrap();
        assert!(p80 > 0 && p80 < p78 && p78 < pmi.midpoint_period);
        assert_eq!(pmi.effective_auto_termination_period, Some(p78));

        let fha_life = evaluate_pmi_schedule(&PmiScheduleInput {
            start_date: "2026-01-01".into(),
            original_property_value_cents: 50_000_000,
            original_loan_amount_cents: 48_250_000, // 96.5% LTV
            annual_rate_bps: 600,
            annual_rate_pct: None,
            term_months: 360,
            pmi_annual_rate_bps: 55,
            pmi_type: PmiType::FhaMip,
            fha_upfront_mip_bps: Some(175),
            rounding_mode: RoundingMode::RoundHalfUp,
        })
        .unwrap();
        assert!(fha_life.life_of_loan_mip);
        assert_eq!(fha_life.effective_auto_termination_period, None);
        assert_eq!(fha_life.upfront_mip_cents, 844_375);

        let fha_11 = evaluate_pmi_schedule(&PmiScheduleInput {
            start_date: "2026-01-01".into(),
            original_property_value_cents: 50_000_000,
            original_loan_amount_cents: 45_000_000, // 90% LTV -> 11 years (132 mo)
            annual_rate_bps: 600,
            annual_rate_pct: None,
            term_months: 360,
            pmi_annual_rate_bps: 50,
            pmi_type: PmiType::FhaMip,
            fha_upfront_mip_bps: None,
            rounding_mode: RoundingMode::RoundHalfUp,
        })
        .unwrap();
        assert!(!fha_11.life_of_loan_mip);
        assert_eq!(fha_11.effective_auto_termination_period, Some(132));
    }

    #[test]
    fn arm_5_1_5_caps_and_neg_amort_recast() {
        let arm = evaluate_arm_schedule(&ArmScheduleInput {
            start_date: "2026-01-01".into(),
            principal_cents: 40_000_000,
            term_months: 360,
            initial_annual_rate_bps: 500,
            initial_annual_rate_pct: None,
            fixed_periods: 60,
            adjustment_interval_periods: 12,
            margin_bps: 275,
            index_rates_bps: vec![
                ArmIndexObservation { effective_period: 61, index_bps: 900 }, // 11.75% -> capped to 10.00% by 5/1/5
            ],
            initial_cap_bps: 500,
            periodic_cap_bps: 100,
            lifetime_cap_bps: 500,
            lifetime_floor_bps: 275,
            rate_rounding_increment_pct: Some(0.125),
            payment_cap_bps: None,
            neg_amort_cap_pct: None,
            rounding_mode: RoundingMode::RoundHalfUp,
        })
        .unwrap();
        assert_eq!(arm.periods[59].annual_rate_bps, 500);
        assert_eq!(arm.periods[60].annual_rate_bps, 1_000);
        assert_eq!(arm.max_rate_bps, 1_000);
        assert_eq!(arm.periods.last().unwrap().closing_balance_cents, 0);

        let opt_arm = evaluate_arm_schedule(&ArmScheduleInput {
            start_date: "2026-01-01".into(),
            principal_cents: 10_000_000,
            term_months: 360,
            initial_annual_rate_bps: 200,
            initial_annual_rate_pct: None,
            fixed_periods: 12,
            adjustment_interval_periods: 12,
            margin_bps: 400,
            index_rates_bps: vec![ArmIndexObservation { effective_period: 13, index_bps: 1_000 }],
            initial_cap_bps: 1_000,
            periodic_cap_bps: 1_000,
            lifetime_cap_bps: 1_200,
            lifetime_floor_bps: 200,
            rate_rounding_increment_pct: None,
            payment_cap_bps: Some(750), // 7.5% payment cap triggers neg-amort
            neg_amort_cap_pct: Some(105),
            rounding_mode: RoundingMode::RoundHalfUp,
        })
        .unwrap();
        assert!(!opt_arm.neg_amort_recast_periods.is_empty());
        assert_eq!(opt_arm.periods.last().unwrap().closing_balance_cents, 0);
    }

    #[test]
    fn buydown_2_1_and_mortgage_certification() {
        let bd_in = BuydownScheduleInput {
            start_date: "2026-01-01".into(),
            principal_cents: 40_000_000,
            term_months: 360,
            note_annual_rate_bps: 700,
            note_annual_rate_pct: None,
            yearly_reductions_bps: vec![200, 100],
            rounding_mode: RoundingMode::RoundHalfUp,
        };
        let bd = evaluate_buydown_schedule(&bd_in).unwrap();
        assert_eq!(bd.periods[0].effective_rate_bps, 500);
        assert_eq!(bd.periods[12].effective_rate_bps, 600);
        assert_eq!(bd.periods[24].effective_rate_bps, 700);
        assert_eq!(bd.periods[24].subsidy_draw_cents, 0);
        assert_eq!(bd.ending_subsidy_balance_cents, 0);
        assert!(bd.total_subsidy_escrow_cents > 0);

        let cert = certify_mortgage_servicing(&MortgageCertificationInput {
            escrow: Some(sample_escrow(60_000)),
            pmi: Some(PmiScheduleInput {
                start_date: "2026-01-01".into(),
                original_property_value_cents: 50_000_000,
                original_loan_amount_cents: 45_000_000,
                annual_rate_bps: 650,
                annual_rate_pct: None,
                term_months: 360,
                pmi_annual_rate_bps: 50,
                pmi_type: PmiType::BorrowerPaidConventional,
                fha_upfront_mip_bps: None,
                rounding_mode: RoundingMode::RoundHalfUp,
            }),
            arm: Some(ArmScheduleInput {
                start_date: "2026-01-01".into(),
                principal_cents: 40_000_000,
                term_months: 360,
                initial_annual_rate_bps: 500,
                initial_annual_rate_pct: None,
                fixed_periods: 60,
                adjustment_interval_periods: 12,
                margin_bps: 275,
                index_rates_bps: vec![ArmIndexObservation { effective_period: 61, index_bps: 600 }],
                initial_cap_bps: 500,
                periodic_cap_bps: 100,
                lifetime_cap_bps: 500,
                lifetime_floor_bps: 275,
                rate_rounding_increment_pct: None,
                payment_cap_bps: None,
                neg_amort_cap_pct: None,
                rounding_mode: RoundingMode::RoundHalfUp,
            }),
            buydown: Some(bd_in),
        })
        .unwrap();
        assert_eq!(cert.status, "CERTIFIED");
        assert!(cert.all_invariants_proved);
        assert_eq!(cert.invariants.len(), 4);

        assert!(certify_mortgage_servicing(&MortgageCertificationInput {
            escrow: None, pmi: None, arm: None, buydown: None,
        })
        .is_err());
    }
}
