//! Commercial, construction, MCA/factor-rate, and ASC 842 / IFRS 16 leasing engine
//! (pure deterministic Rust, zero new external deps).
//!
//! All three APIs support multi-currency minor units via `currencyMinorUnits` (`0` JPY/KRW,
//! `2` USD/EUR/GBP default, `3` KWD/BHD/OMR).

use crate::calendar::{resolve_rate_millionths, DayCountConvention, RATE_MILLIONTHS_DENOM};
use crate::date::Ymd;
use crate::rounding::{round_rational, RoundingMode};
use crate::tila::{calculate_dated_apr, AprUnitPeriod, DatedAprInput, DatedCashFlow};
use crate::{checked_add_i64, checked_sub_i64, i128_to_i64_checked, MAX_MONETARY_CENTS};
use serde::{Deserialize, Serialize};

fn validate_minor_units(minor_units: Option<u8>) -> Result<u8, String> {
    let mu = minor_units.unwrap_or(2);
    if !matches!(mu, 0 | 2 | 3) {
        return Err("currencyMinorUnits must be 0, 2, or 3".into());
    }
    Ok(mu)
}

fn period_year_denom(conv: DayCountConvention) -> i128 {
    match conv {
        DayCountConvention::Actual360
        | DayCountConvention::Thirty360
        | DayCountConvention::Thirty360Us => 360,
        DayCountConvention::Actual365
        | DayCountConvention::ActualActual
        | DayCountConvention::ActualActualIcma
        | DayCountConvention::ThirtyActual => 365,
    }
}

// ============================================================================
// 1. Multi-Draw Commercial / Construction Credit Facility
// ============================================================================

/// A dated draw or principal repayment event on a credit facility (1-indexed period).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FacilityEvent {
    pub period: u32,
    pub amount_minor_units: i64,
}

/// Optional senior/mezzanine debt tranche for waterfall repayment allocation.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FacilityTranche {
    pub id: String,
    /// Lower value = higher seniority (e.g., `1` = Senior, `2` = Mezzanine).
    pub priority: u32,
    pub principal_minor_units: i64,
    /// Validated informational rate in basis points (facility interest uses facility-level `annualRateBps`/`annualRatePct`).
    #[serde(default)]
    pub annual_rate_bps: i64,
    /// Validated informational rate in percent (facility interest uses facility-level `annualRateBps`/`annualRatePct`).
    #[serde(default)]
    pub annual_rate_pct: Option<f64>,
}

/// Input for [`evaluate_credit_facility`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreditFacilityInput {
    pub start_date: String,
    pub commitment_minor_units: i64,
    #[serde(default)]
    pub currency_minor_units: Option<u8>,
    pub term_months: u32,
    #[serde(default = "crate::calendar::rate_not_given", skip_serializing_if = "crate::calendar::is_rate_not_given")]
    pub annual_rate_bps: i64,
    #[serde(default)]
    pub annual_rate_pct: Option<f64>,
    /// Annual commitment fee on undrawn balance in bps (e.g., `50` = 0.50%).
    #[serde(default)]
    pub undrawn_fee_bps: i64,
    /// Optional funded interest reserve that pays monthly interest automatically until exhausted.
    #[serde(default)]
    pub interest_reserve_minor_units: i64,
    #[serde(default)]
    pub convention: DayCountConvention,
    #[serde(default)]
    pub rounding_mode: RoundingMode,
    #[serde(default)]
    pub draws: Vec<FacilityEvent>,
    #[serde(default)]
    pub repayments: Vec<FacilityEvent>,
    #[serde(default)]
    pub tranches: Vec<FacilityTranche>,
}

/// Repayment allocated to one tranche during a facility period.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrancheAllocation {
    pub id: String,
    pub priority: u32,
    pub principal_paid_minor_units: i64,
    pub ending_balance_minor_units: i64,
}

/// One monthly period in [`CreditFacilityReport`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreditFacilityPeriodRow {
    pub period: u32,
    pub due_date: String,
    pub opening_drawn_minor_units: i64,
    pub draw_minor_units: i64,
    pub repayment_minor_units: i64,
    pub drawn_balance_minor_units: i64,
    pub undrawn_balance_minor_units: i64,
    pub interest_minor_units: i64,
    pub undrawn_fee_minor_units: i64,
    pub interest_from_reserve_minor_units: i64,
    pub cash_interest_due_minor_units: i64,
    pub reserve_remaining_minor_units: i64,
    pub tranche_allocations: Vec<TrancheAllocation>,
}

/// Output from [`evaluate_credit_facility`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreditFacilityReport {
    pub currency_minor_units: u8,
    pub commitment_minor_units: i64,
    pub total_drawn_minor_units: i64,
    pub total_repaid_minor_units: i64,
    pub ending_drawn_minor_units: i64,
    pub total_interest_minor_units: i64,
    pub total_undrawn_fees_minor_units: i64,
    pub total_reserve_used_minor_units: i64,
    pub ending_reserve_minor_units: i64,
    pub periods: Vec<CreditFacilityPeriodRow>,
}

/// Evaluate a multi-draw construction or commercial credit facility with undrawn fees,
/// interest reserve drawdown, and optional senior/mezzanine tranche waterfall.
pub fn evaluate_credit_facility(
    input: &CreditFacilityInput,
) -> Result<CreditFacilityReport, String> {
    let start = Ymd::parse(&input.start_date)
        .ok_or_else(|| format!("Invalid startDate: {}", input.start_date))?;
    let minor_units = validate_minor_units(input.currency_minor_units)?;
    if !(1..=MAX_MONETARY_CENTS).contains(&input.commitment_minor_units) {
        return Err(format!(
            "commitmentMinorUnits must be 1..={}",
            MAX_MONETARY_CENTS
        ));
    }
    if !(1..=480).contains(&input.term_months) {
        return Err("termMonths must be 1..=480".into());
    }
    if !(0..=1_000).contains(&input.undrawn_fee_bps) {
        return Err("undrawnFeeBps must be 0..=1000".into());
    }
    if !(0..=MAX_MONETARY_CENTS).contains(&input.interest_reserve_minor_units) {
        return Err(format!(
            "interestReserveMinorUnits must be 0..={}",
            MAX_MONETARY_CENTS
        ));
    }

    for ev in input.draws.iter().chain(input.repayments.iter()) {
        if !(1..=input.term_months).contains(&ev.period) {
            return Err(format!(
                "Facility event period {} must be 1..={}",
                ev.period, input.term_months
            ));
        }
        if !(1..=MAX_MONETARY_CENTS).contains(&ev.amount_minor_units) {
            return Err("Facility event amountMinorUnits must be positive and within bounds".into());
        }
    }

    let rate_m = resolve_rate_millionths(input.annual_rate_bps, input.annual_rate_pct)?;
    let year_den = period_year_denom(input.convention);

    let mut tranches: Vec<(String, u32, i64)> = input
        .tranches
        .iter()
        .map(|t| (t.id.clone(), t.priority, t.principal_minor_units))
        .collect();
    tranches.sort_by_key(|t| t.1);
    for t in &tranches {
        if t.0.trim().is_empty() || !(0..=MAX_MONETARY_CENTS).contains(&t.2) {
            return Err("Invalid tranche id or principalMinorUnits".into());
        }
    }
    for t in &input.tranches {
        resolve_rate_millionths(t.annual_rate_bps, t.annual_rate_pct)?;
    }

    let mut drawn = 0i64;
    let mut reserve = input.interest_reserve_minor_units;
    let mut total_drawn = 0i64;
    let mut total_repaid = 0i64;
    let mut total_int = 0i64;
    let mut total_undrawn_fee = 0i64;
    let mut total_reserve_used = 0i64;
    let mut prev_date = start;
    let mut periods = Vec::with_capacity(input.term_months as usize);

    for p in 1..=input.term_months {
        let due = start.add_months(p as i32, Some(start.day));
        let days = if matches!(
            input.convention,
            DayCountConvention::Thirty360 | DayCountConvention::Thirty360Us
        ) {
            30i128
        } else {
            prev_date.days_between(due).max(1) as i128
        };
        prev_date = due;

        let opening = drawn;
        let draw_amt = input
            .draws
            .iter()
            .filter(|d| d.period == p)
            .try_fold(0i64, |acc, d| checked_add_i64(acc, d.amount_minor_units, "facilityDraw"))?;
        let after_draw = checked_add_i64(opening, draw_amt, "facilityDrawnBalance")?;
        if after_draw > input.commitment_minor_units {
            return Err(format!(
                "Drawn balance {} exceeds commitmentMinorUnits {} at period {}",
                after_draw, input.commitment_minor_units, p
            ));
        }

        let interest = i128_to_i64_checked(
            round_rational(
                (after_draw as i128) * (rate_m as i128) * days,
                RATE_MILLIONTHS_DENOM * year_den,
                input.rounding_mode,
            ),
            "facilityInterest",
        )?;
        let undrawn = input.commitment_minor_units - after_draw;
        let undrawn_fee = i128_to_i64_checked(
            round_rational(
                (undrawn as i128) * (input.undrawn_fee_bps as i128) * days,
                10_000 * year_den,
                input.rounding_mode,
            ),
            "facilityUndrawnFee",
        )?;

        let from_reserve = interest.min(reserve);
        reserve -= from_reserve;
        let cash_int_due = interest - from_reserve;

        let raw_repay = input
            .repayments
            .iter()
            .filter(|r| r.period == p)
            .try_fold(0i64, |acc, r| checked_add_i64(acc, r.amount_minor_units, "facilityRepay"))?;
        let repay_amt = raw_repay.min(after_draw);
        drawn = after_draw - repay_amt;

        let mut tranche_rem = repay_amt;
        let mut tranche_allocations = Vec::with_capacity(tranches.len());
        for (tid, prio, tbal) in &mut tranches {
            let take = tranche_rem.min(*tbal);
            *tbal -= take;
            tranche_rem -= take;
            tranche_allocations.push(TrancheAllocation {
                id: tid.clone(),
                priority: *prio,
                principal_paid_minor_units: take,
                ending_balance_minor_units: *tbal,
            });
        }

        total_drawn = checked_add_i64(total_drawn, draw_amt, "totalDrawn")?;
        total_repaid = checked_add_i64(total_repaid, repay_amt, "totalRepaid")?;
        total_int = checked_add_i64(total_int, interest, "totalInterest")?;
        total_undrawn_fee = checked_add_i64(total_undrawn_fee, undrawn_fee, "totalUndrawnFees")?;
        total_reserve_used = checked_add_i64(total_reserve_used, from_reserve, "totalReserveUsed")?;

        periods.push(CreditFacilityPeriodRow {
            period: p,
            due_date: due.to_iso(),
            opening_drawn_minor_units: opening,
            draw_minor_units: draw_amt,
            repayment_minor_units: repay_amt,
            drawn_balance_minor_units: drawn,
            undrawn_balance_minor_units: input.commitment_minor_units - drawn,
            interest_minor_units: interest,
            undrawn_fee_minor_units: undrawn_fee,
            interest_from_reserve_minor_units: from_reserve,
            cash_interest_due_minor_units: cash_int_due,
            reserve_remaining_minor_units: reserve,
            tranche_allocations,
        });
    }

    Ok(CreditFacilityReport {
        currency_minor_units: minor_units,
        commitment_minor_units: input.commitment_minor_units,
        total_drawn_minor_units: total_drawn,
        total_repaid_minor_units: total_repaid,
        ending_drawn_minor_units: drawn,
        total_interest_minor_units: total_int,
        total_undrawn_fees_minor_units: total_undrawn_fee,
        total_reserve_used_minor_units: total_reserve_used,
        ending_reserve_minor_units: reserve,
        periods,
    })
}

// ============================================================================
// 2. Factor-Rate / Merchant Cash Advance (MCA) + Imputed APR
// ============================================================================

/// Input for [`evaluate_mca_factor_loan`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McaFactorLoanInput {
    pub start_date: String,
    pub advance_amount_minor_units: i64,
    /// Factor rate in millionths (`1_250_000` = `1.25x`).
    pub factor_rate_millionths: i64,
    pub payment_count: u32,
    /// Calendar days between payments (`1` daily, `7` weekly, `30` monthly).
    pub payment_frequency_days: u32,
    #[serde(default)]
    pub origination_fee_minor_units: i64,
    /// Optional validated informational holdback percentage of card/revenue receipts in bps (e.g., `1500` = 15%); does not alter the fixed payment schedule.
    #[serde(default)]
    pub holdback_bps: Option<i64>,
    #[serde(default)]
    pub currency_minor_units: Option<u8>,
    #[serde(default)]
    pub rounding_mode: RoundingMode,
}

/// One scheduled payment row in [`McaFactorLoanReport`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McaPaymentRow {
    pub period: u32,
    pub due_date: String,
    pub payment_minor_units: i64,
    pub remaining_payback_minor_units: i64,
}

/// Output from [`evaluate_mca_factor_loan`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McaFactorLoanReport {
    pub currency_minor_units: u8,
    pub advance_amount_minor_units: i64,
    pub net_funded_minor_units: i64,
    pub factor_rate_millionths: i64,
    pub payback_amount_minor_units: i64,
    pub finance_charge_minor_units: i64,
    pub regular_payment_minor_units: i64,
    pub final_payment_minor_units: i64,
    pub imputed_apr_pct: f64,
    pub imputed_apr_bps: i64,
    pub schedule: Vec<McaPaymentRow>,
}

/// Evaluate a factor-rate / Merchant Cash Advance schedule and compute its true imputed APR.
pub fn evaluate_mca_factor_loan(
    input: &McaFactorLoanInput,
) -> Result<McaFactorLoanReport, String> {
    let start = Ymd::parse(&input.start_date)
        .ok_or_else(|| format!("Invalid startDate: {}", input.start_date))?;
    let minor_units = validate_minor_units(input.currency_minor_units)?;
    if !(1..=MAX_MONETARY_CENTS).contains(&input.advance_amount_minor_units) {
        return Err(format!(
            "advanceAmountMinorUnits must be 1..={}",
            MAX_MONETARY_CENTS
        ));
    }
    if !(1_000_000..=5_000_000).contains(&input.factor_rate_millionths) {
        return Err("factorRateMillionths must be 1000000..=5000000 (1.00x..=5.00x)".into());
    }
    if !(1..=1_500).contains(&input.payment_count) {
        return Err("paymentCount must be 1..=1500".into());
    }
    if !(1..=365).contains(&input.payment_frequency_days) {
        return Err("paymentFrequencyDays must be 1..=365".into());
    }
    if input.origination_fee_minor_units < 0
        || input.origination_fee_minor_units >= input.advance_amount_minor_units
    {
        return Err("originationFeeMinorUnits must be 0..advanceAmountMinorUnits".into());
    }
    if let Some(hb) = input.holdback_bps {
        if !(1..=10_000).contains(&hb) {
            return Err("holdbackBps must be 1..=10000".into());
        }
    }

    let net_funded = checked_sub_i64(
        input.advance_amount_minor_units,
        input.origination_fee_minor_units,
        "netFundedMinorUnits",
    )?;
    let payback = i128_to_i64_checked(
        round_rational(
            (input.advance_amount_minor_units as i128) * (input.factor_rate_millionths as i128),
            1_000_000,
            input.rounding_mode,
        ),
        "paybackAmountMinorUnits",
    )?;
    let finance_charge = checked_sub_i64(payback, net_funded, "financeChargeMinorUnits")?.max(0);
    let reg_pmt = i128_to_i64_checked(
        round_rational(
            payback as i128,
            input.payment_count as i128,
            input.rounding_mode,
        ),
        "regularPaymentMinorUnits",
    )?;

    let mut rem = payback;
    let mut schedule = Vec::with_capacity(input.payment_count as usize);
    let mut apr_pmts = Vec::with_capacity(input.payment_count as usize);
    let mut final_pmt = reg_pmt;

    for p in 1..=input.payment_count {
        let due_date = start
            .add_days((p as i64) * (input.payment_frequency_days as i64))
            .to_iso();
        let amt = if p == input.payment_count {
            rem
        } else {
            reg_pmt.min(rem)
        };
        rem -= amt;
        if p == input.payment_count {
            final_pmt = amt;
        }
        if amt > 0 {
            apr_pmts.push(DatedCashFlow {
                date: due_date.clone(),
                amount_cents: amt,
            });
        }
        schedule.push(McaPaymentRow {
            period: p,
            due_date,
            payment_minor_units: amt,
            remaining_payback_minor_units: rem,
        });
    }

    let unit_period = match input.payment_frequency_days {
        7 => Some(AprUnitPeriod::Weekly),
        14 => Some(AprUnitPeriod::BiWeekly),
        28 => Some(AprUnitPeriod::EveryFourWeeks),
        30 => Some(AprUnitPeriod::Monthly),
        _ => Some(AprUnitPeriod::CustomDays),
    };
    let custom_len = if matches!(unit_period, Some(AprUnitPeriod::CustomDays)) {
        Some(input.payment_frequency_days)
    } else {
        None
    };

    let apr_rep = calculate_dated_apr(&DatedAprInput {
        advances: vec![DatedCashFlow {
            date: input.start_date.clone(),
            amount_cents: input.advance_amount_minor_units,
        }],
        payments: apr_pmts,
        prepaid_finance_charge_cents: input.origination_fee_minor_units,
        unit_period,
        custom_period_length: custom_len,
        single_payment_basis: None,
    })?;

    Ok(McaFactorLoanReport {
        currency_minor_units: minor_units,
        advance_amount_minor_units: input.advance_amount_minor_units,
        net_funded_minor_units: net_funded,
        factor_rate_millionths: input.factor_rate_millionths,
        payback_amount_minor_units: payback,
        finance_charge_minor_units: finance_charge,
        regular_payment_minor_units: reg_pmt,
        final_payment_minor_units: final_pmt,
        imputed_apr_pct: apr_rep.annual_percentage_rate_pct,
        imputed_apr_bps: apr_rep.annual_percentage_rate_bps,
        schedule,
    })
}

// ============================================================================
// 3. ASC 842 / IFRS 16 Finance & Operating Lease Accounting
// ============================================================================

/// Lease accounting classification under ASC 842 / IFRS 16.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LeaseClassification {
    #[default]
    Finance,
    Operating,
}

/// Payment timing convention for ASC 842 / IFRS 16 lease schedules.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LeasePaymentTiming {
    /// Ordinary annuity: payments occur at the end of each monthly period (default).
    #[default]
    EndOfPeriod,
    /// Annuity due: payments occur at the beginning of each monthly period.
    BeginningOfPeriod,
}

/// Input for [`evaluate_lease_schedule`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LeaseScheduleInput {
    pub start_date: String,
    pub term_months: u32,
    pub monthly_lease_payment_minor_units: i64,
    #[serde(default = "crate::calendar::rate_not_given", skip_serializing_if = "crate::calendar::is_rate_not_given")]
    pub discount_rate_bps: i64,
    #[serde(default)]
    pub discount_rate_pct: Option<f64>,
    #[serde(default)]
    pub classification: LeaseClassification,
    #[serde(default)]
    pub payment_timing: LeasePaymentTiming,
    #[serde(default)]
    pub initial_direct_costs_minor_units: i64,
    #[serde(default)]
    pub prepaid_lease_minor_units: i64,
    #[serde(default)]
    pub lease_incentives_minor_units: i64,
    #[serde(default)]
    pub guaranteed_residual_minor_units: i64,
    #[serde(default)]
    pub currency_minor_units: Option<u8>,
    #[serde(default)]
    pub rounding_mode: RoundingMode,
}

/// One monthly row in [`LeaseScheduleReport`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeasePeriodRow {
    pub period: u32,
    pub due_date: String,
    pub opening_liability_minor_units: i64,
    pub lease_payment_minor_units: i64,
    pub interest_expense_minor_units: i64,
    pub liability_reduction_minor_units: i64,
    pub closing_liability_minor_units: i64,
    pub rou_amortization_minor_units: i64,
    pub closing_rou_asset_minor_units: i64,
    pub total_lease_expense_minor_units: i64,
}

/// Output from [`evaluate_lease_schedule`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaseScheduleReport {
    pub classification: LeaseClassification,
    #[serde(default)]
    pub payment_timing: LeasePaymentTiming,
    pub currency_minor_units: u8,
    pub initial_lease_liability_minor_units: i64,
    pub initial_rou_asset_minor_units: i64,
    pub straight_line_monthly_expense_minor_units: i64,
    pub total_lease_payments_minor_units: i64,
    pub total_interest_expense_minor_units: i64,
    pub total_rou_amortization_minor_units: i64,
    pub total_lease_expense_minor_units: i64,
    pub periods: Vec<LeasePeriodRow>,
}

/// Evaluate an ASC 842 / IFRS 16 finance or operating lease schedule.
pub fn evaluate_lease_schedule(input: &LeaseScheduleInput) -> Result<LeaseScheduleReport, String> {
    let start = Ymd::parse(&input.start_date)
        .ok_or_else(|| format!("Invalid startDate: {}", input.start_date))?;
    let minor_units = validate_minor_units(input.currency_minor_units)?;
    if !(1..=360).contains(&input.term_months) {
        return Err("termMonths must be 1..=360".into());
    }
    if !(1..=MAX_MONETARY_CENTS).contains(&input.monthly_lease_payment_minor_units) {
        return Err(format!(
            "monthlyLeasePaymentMinorUnits must be 1..={}",
            MAX_MONETARY_CENTS
        ));
    }
    for (name, val) in [
        ("initialDirectCostsMinorUnits", input.initial_direct_costs_minor_units),
        ("prepaidLeaseMinorUnits", input.prepaid_lease_minor_units),
        ("leaseIncentivesMinorUnits", input.lease_incentives_minor_units),
        ("guaranteedResidualMinorUnits", input.guaranteed_residual_minor_units),
    ] {
        if !(0..=MAX_MONETARY_CENTS).contains(&val) {
            return Err(format!("{name} must be 0..={MAX_MONETARY_CENTS}"));
        }
    }
    let disc_m = resolve_rate_millionths(input.discount_rate_bps, input.discount_rate_pct)?;
    let r = (disc_m as f64) / (RATE_MILLIONTHS_DENOM as f64) / 12.0;

    let pmt = input.monthly_lease_payment_minor_units as f64;
    let n = input.term_months as f64;
    let res = input.guaranteed_residual_minor_units as f64;
    let pv_f = if r == 0.0 {
        pmt * n + res
    } else if input.payment_timing == LeasePaymentTiming::BeginningOfPeriod {
        pmt * ((1.0 - (1.0 + r).powf(-n)) / r) * (1.0 + r) + res * (1.0 + r).powf(-n)
    } else {
        pmt * (1.0 - (1.0 + r).powf(-n)) / r + res * (1.0 + r).powf(-n)
    };
    if !pv_f.is_finite() || pv_f < 0.0 || pv_f > (MAX_MONETARY_CENTS as f64) {
        return Err("Lease present value overflowed finite monetary bounds".into());
    }
    let initial_liability = pv_f.round() as i64;
    let initial_rou = checked_sub_i64(
        checked_add_i64(
            checked_add_i64(
                initial_liability,
                input.initial_direct_costs_minor_units,
                "initialRouAsset",
            )?,
            input.prepaid_lease_minor_units,
            "initialRouAsset",
        )?,
        input.lease_incentives_minor_units,
        "initialRouAsset",
    )?;
    if initial_rou < 0 {
        return Err("initialRouAssetMinorUnits must not be negative".into());
    }

    let total_pmts = checked_add_i64(
        (input.monthly_lease_payment_minor_units as i128 * input.term_months as i128)
            .try_into()
            .map_err(|_| "totalLeasePayments overflowed i64".to_string())?,
        input.guaranteed_residual_minor_units,
        "totalLeasePayments",
    )?;
    let total_net_cost = checked_sub_i64(
        checked_add_i64(
            checked_add_i64(
                total_pmts,
                input.initial_direct_costs_minor_units,
                "totalNetCost",
            )?,
            input.prepaid_lease_minor_units,
            "totalNetCost",
        )?,
        input.lease_incentives_minor_units,
        "totalNetCost",
    )?;
    if total_net_cost < 0 {
        return Err("totalNetCost must not be negative".into());
    }
    let sl_expense = i128_to_i64_checked(
        round_rational(
            total_net_cost as i128,
            input.term_months as i128,
            input.rounding_mode,
        ),
        "straightLineExpense",
    )?;
    let fin_rou_amort = i128_to_i64_checked(
        round_rational(
            initial_rou as i128,
            input.term_months as i128,
            input.rounding_mode,
        ),
        "financeRouAmortization",
    )?;

    let mut liab = initial_liability;
    let mut rou = initial_rou;
    let mut total_int = 0i64;
    let mut total_rou_amort = 0i64;
    let mut total_exp = 0i64;
    let mut periods = Vec::with_capacity(input.term_months as usize);

    for p in 1..=input.term_months {
        let is_annuity_due = input.payment_timing == LeasePaymentTiming::BeginningOfPeriod;
        let due_date = if is_annuity_due {
            start.add_months((p - 1) as i32, Some(start.day)).to_iso()
        } else {
            start.add_months(p as i32, Some(start.day)).to_iso()
        };
        let is_last = p == input.term_months;
        let opening_liab = liab;
        let cash_pmt = if is_last && !is_annuity_due {
            checked_add_i64(
                input.monthly_lease_payment_minor_units,
                input.guaranteed_residual_minor_units,
                "finalLeasePayment",
            )?
        } else {
            input.monthly_lease_payment_minor_units
        };
        let (interest, liab_red, next_liab) = if is_annuity_due {
            let post_pmt = checked_sub_i64(
                opening_liab,
                input.monthly_lease_payment_minor_units,
                "leasePostPaymentLiability",
            )?
            .max(0);
            let int = if input.guaranteed_residual_minor_units == 0 {
                if is_last {
                    0
                } else if p + 1 == input.term_months {
                    checked_sub_i64(
                        input.monthly_lease_payment_minor_units,
                        post_pmt,
                        "leaseInterest",
                    )?
                    .max(0)
                } else {
                    i128_to_i64_checked(
                        round_rational(
                            (post_pmt as i128) * (disc_m as i128),
                            RATE_MILLIONTHS_DENOM * 12,
                            input.rounding_mode,
                        ),
                        "leaseInterest",
                    )?
                }
            } else if is_last {
                checked_sub_i64(
                    input.guaranteed_residual_minor_units,
                    post_pmt,
                    "leaseInterest",
                )?
                .max(0)
            } else {
                i128_to_i64_checked(
                    round_rational(
                        (post_pmt as i128) * (disc_m as i128),
                        RATE_MILLIONTHS_DENOM * 12,
                        input.rounding_mode,
                    ),
                    "leaseInterest",
                )?
            };
            let closing = if is_last {
                if input.guaranteed_residual_minor_units > 0 {
                    input.guaranteed_residual_minor_units
                } else {
                    0
                }
            } else {
                checked_add_i64(post_pmt, int, "closingLeaseLiability")?
            };
            let red = checked_sub_i64(opening_liab, closing, "leaseLiabilityReduction")?;
            (int, red, closing)
        } else {
            let int = if is_last {
                // Exact convergence so ending liability equals 0 on the final payment.
                checked_sub_i64(cash_pmt, opening_liab, "leaseInterest")?.max(0)
            } else {
                i128_to_i64_checked(
                    round_rational(
                        (opening_liab as i128) * (disc_m as i128),
                        RATE_MILLIONTHS_DENOM * 12,
                        input.rounding_mode,
                    ),
                    "leaseInterest",
                )?
            };
            let red = if is_last {
                opening_liab
            } else {
                checked_sub_i64(cash_pmt, int, "leaseLiabilityReduction")?
                    .max(0)
                    .min(opening_liab)
            };
            let closing = if is_last {
                0
            } else {
                checked_sub_i64(opening_liab, red, "closingLeaseLiability")?
            };
            (int, red, closing)
        };
        liab = next_liab;
        if !(0..=MAX_MONETARY_CENTS).contains(&liab) {
            return Err("closingLeaseLiability exceeded finite monetary bounds".into());
        }

        let (rou_amort, period_exp) = match input.classification {
            LeaseClassification::Finance => {
                let ra = if is_last { rou } else { fin_rou_amort.min(rou) };
                (ra, checked_add_i64(interest, ra, "periodLeaseExpense")?)
            }
            LeaseClassification::Operating => {
                let ra = if is_last {
                    rou
                } else {
                    checked_sub_i64(sl_expense, interest, "operatingRouAmort")?.clamp(0, rou)
                };
                let exp = if is_last {
                    checked_add_i64(interest, ra, "periodLeaseExpense")?
                } else {
                    sl_expense
                };
                (ra, exp)
            }
        };
        rou = checked_sub_i64(rou, rou_amort, "closingRouAsset")?;

        total_int = checked_add_i64(total_int, interest, "totalLeaseInterest")?;
        total_rou_amort = checked_add_i64(total_rou_amort, rou_amort, "totalRouAmort")?;
        total_exp = checked_add_i64(total_exp, period_exp, "totalLeaseExpense")?;

        periods.push(LeasePeriodRow {
            period: p,
            due_date,
            opening_liability_minor_units: opening_liab,
            lease_payment_minor_units: cash_pmt,
            interest_expense_minor_units: interest,
            liability_reduction_minor_units: liab_red,
            closing_liability_minor_units: liab,
            rou_amortization_minor_units: rou_amort,
            closing_rou_asset_minor_units: rou,
            total_lease_expense_minor_units: period_exp,
        });
    }

    if input.payment_timing == LeasePaymentTiming::BeginningOfPeriod
        && input.guaranteed_residual_minor_units > 0
    {
        periods.push(LeasePeriodRow {
            period: input.term_months + 1,
            due_date: start
                .add_months(input.term_months as i32, Some(start.day))
                .to_iso(),
            opening_liability_minor_units: liab,
            lease_payment_minor_units: input.guaranteed_residual_minor_units,
            interest_expense_minor_units: 0,
            liability_reduction_minor_units: liab,
            closing_liability_minor_units: 0,
            rou_amortization_minor_units: 0,
            closing_rou_asset_minor_units: 0,
            total_lease_expense_minor_units: 0,
        });
    }

    Ok(LeaseScheduleReport {
        classification: input.classification,
        payment_timing: input.payment_timing,
        currency_minor_units: minor_units,
        initial_lease_liability_minor_units: initial_liability,
        initial_rou_asset_minor_units: initial_rou,
        straight_line_monthly_expense_minor_units: sl_expense,
        total_lease_payments_minor_units: total_pmts,
        total_interest_expense_minor_units: total_int,
        total_rou_amortization_minor_units: total_rou_amort,
        total_lease_expense_minor_units: total_exp,
        periods,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credit_facility_reserve_undrawn_fee_and_tranche_waterfall() {
        let rep = evaluate_credit_facility(&CreditFacilityInput {
            start_date: "2026-01-01".into(),
            commitment_minor_units: 100_000_000, // $1M
            currency_minor_units: Some(2),
            term_months: 6,
            annual_rate_bps: 800,
            annual_rate_pct: None,
            undrawn_fee_bps: 50,
            interest_reserve_minor_units: 1_000_000, // $10k reserve
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfUp,
            draws: vec![
                FacilityEvent { period: 1, amount_minor_units: 40_000_000 },
                FacilityEvent { period: 2, amount_minor_units: 20_000_000 },
            ],
            repayments: vec![FacilityEvent { period: 5, amount_minor_units: 45_000_000 }],
            tranches: vec![
                FacilityTranche { id: "mezz".into(), priority: 2, principal_minor_units: 20_000_000, annual_rate_bps: 1_200, annual_rate_pct: None },
                FacilityTranche { id: "senior".into(), priority: 1, principal_minor_units: 40_000_000, annual_rate_bps: 700, annual_rate_pct: None },
            ],
        })
        .unwrap();
        assert_eq!(rep.total_drawn_minor_units, 60_000_000);
        assert_eq!(rep.ending_drawn_minor_units, 15_000_000);
        assert!(rep.total_reserve_used_minor_units > 0);
        // Senior tranche ($400k) fully cleared before Mezzanine gets remaining $50k!
        let p5 = &rep.periods[4];
        assert_eq!(p5.tranche_allocations[0].id, "senior");
        assert_eq!(p5.tranche_allocations[0].ending_balance_minor_units, 0);
        assert_eq!(p5.tranche_allocations[1].id, "mezz");
        assert_eq!(p5.tranche_allocations[1].principal_paid_minor_units, 5_000_000);
        assert_eq!(p5.tranche_allocations[1].ending_balance_minor_units, 15_000_000);
    }

    #[test]
    fn mca_factor_rate_and_jpy_zero_minor_units() {
        let rep = evaluate_mca_factor_loan(&McaFactorLoanInput {
            start_date: "2026-01-01".into(),
            advance_amount_minor_units: 10_000_000, // $100k
            factor_rate_millionths: 1_250_000,      // 1.25x
            payment_count: 100,
            payment_frequency_days: 7,
            origination_fee_minor_units: 300_000, // $3k fee
            holdback_bps: Some(1_500),
            currency_minor_units: Some(2),
            rounding_mode: RoundingMode::RoundHalfUp,
        })
        .unwrap();
        assert_eq!(rep.payback_amount_minor_units, 12_500_000);
        assert_eq!(rep.net_funded_minor_units, 9_700_000);
        assert_eq!(rep.finance_charge_minor_units, 2_800_000);
        assert_eq!(rep.schedule.last().unwrap().remaining_payback_minor_units, 0);
        assert!(rep.imputed_apr_pct > 20.0);

        let jpy = evaluate_mca_factor_loan(&McaFactorLoanInput {
            start_date: "2026-01-01".into(),
            advance_amount_minor_units: 1_000_000, // ¥1,000,000
            factor_rate_millionths: 1_100_000,
            payment_count: 10,
            payment_frequency_days: 30,
            origination_fee_minor_units: 0,
            holdback_bps: None,
            currency_minor_units: Some(0),
            rounding_mode: RoundingMode::RoundHalfUp,
        })
        .unwrap();
        assert_eq!(jpy.currency_minor_units, 0);
        assert_eq!(jpy.payback_amount_minor_units, 1_100_000);
    }

    #[test]
    fn asc842_finance_and_operating_leases_converge_to_zero() {
        let fin = evaluate_lease_schedule(&LeaseScheduleInput {
            start_date: "2026-01-01".into(),
            term_months: 36,
            monthly_lease_payment_minor_units: 100_000, // $1,000/mo
            discount_rate_bps: 600,
            discount_rate_pct: None,
            classification: LeaseClassification::Finance,
            payment_timing: LeasePaymentTiming::EndOfPeriod,
            initial_direct_costs_minor_units: 0,
            prepaid_lease_minor_units: 0,
            lease_incentives_minor_units: 0,
            guaranteed_residual_minor_units: 0,
            currency_minor_units: Some(2),
            rounding_mode: RoundingMode::RoundHalfUp,
        })
        .unwrap();
        assert_eq!(fin.periods.last().unwrap().closing_liability_minor_units, 0);
        assert_eq!(fin.periods.last().unwrap().closing_rou_asset_minor_units, 0);
        assert_eq!(fin.total_rou_amortization_minor_units, fin.initial_rou_asset_minor_units);

        let op = evaluate_lease_schedule(&LeaseScheduleInput {
            start_date: "2026-01-01".into(),
            term_months: 36,
            monthly_lease_payment_minor_units: 100_000,
            discount_rate_bps: 600,
            discount_rate_pct: None,
            classification: LeaseClassification::Operating,
            payment_timing: LeasePaymentTiming::EndOfPeriod,
            initial_direct_costs_minor_units: 0,
            prepaid_lease_minor_units: 0,
            lease_incentives_minor_units: 0,
            guaranteed_residual_minor_units: 0,
            currency_minor_units: Some(3), // e.g. KWD
            rounding_mode: RoundingMode::RoundHalfUp,
        })
        .unwrap();
        assert_eq!(op.currency_minor_units, 3);
        assert_eq!(op.periods.last().unwrap().closing_liability_minor_units, 0);
        assert_eq!(op.periods.last().unwrap().closing_rou_asset_minor_units, 0);
        assert_eq!(op.total_lease_expense_minor_units, 3_600_000);
    }
}
