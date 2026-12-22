//! Full Servicing calculation engine (pure deterministic Rust).
//! Implements amortization schedules, bill generation, deposit traces,
//! payment allocation strategies (FIFO / LIFO / CustomOrder / EqualDistribution), and TILA APR:
//! - Amortized & Daily Simple Interest (DSI) billing models
//! - All 6 day-count conventions & all 12 rounding modes
//! - Mid-loan rate changes, payment amount overrides, balance modifications, term extensions, per-term fees
//! - Deposits with partial/full refunds, ad-hoc refunds, split-bill allocation traces
//! - Point-in-time `snapshotDate` evaluation (Time Travel mode): past-due days, open bills, payoff quote, highlights
//! - Markdown Loan Explanation & Transparency generator

use crate::calendar::{
    calculate_payoff_quote, days_between_convention, try_interest_cents_for_interval, DayCountConvention,
};
use crate::date::Ymd;
use crate::dsi::accrue_across_rates;
use crate::fixed_monthly::level_payment_cents;
use crate::rounding::RoundingMode;
use crate::tila::{generate_tila_disclosure_dated, TilaDisclosure, TilaPaymentRow};
use crate::{checked_add_i64, checked_sub_i64, MAX_MONETARY_CENTS};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BillingModel {
    Amortized,
    DailySimpleInterest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AllocationStrategy {
    Fifo,
    Lifo,
    CustomOrder,
    EqualDistribution,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PaymentFrequency {
    #[default]
    Monthly,
    SemiMonthly,
    BiWeekly,
    Weekly,
}

impl PaymentFrequency {
    pub fn periods_per_year(self) -> f64 {
        match self {
            PaymentFrequency::Monthly => 12.0,
            PaymentFrequency::SemiMonthly => 24.0,
            PaymentFrequency::BiWeekly => 26.0,
            PaymentFrequency::Weekly => 52.0,
        }
    }

    pub fn due_date_for_period(self, start: Ymd, period: u32) -> Ymd {
        match self {
            PaymentFrequency::Monthly => start.add_months(period as i32, Some(start.day)),
            PaymentFrequency::SemiMonthly => {
                // Calendar half-months anchored strictly to `start.day` (clamped only per target month):
                //   start.day <= 15 => anchor days are (start.day, start.day + 15)
                //   start.day >  15 => anchor days are (start.day - 15, start.day)
                let whole_months = (period / 2) as i32;
                if period % 2 == 0 {
                    start.add_months(whole_months, Some(start.day))
                } else if start.day <= 15 {
                    start.add_months(whole_months, Some(start.day + 15))
                } else {
                    start.add_months(whole_months + 1, Some(start.day - 15))
                }
            }
            PaymentFrequency::BiWeekly => start.add_days(period as i64 * 14),
            PaymentFrequency::Weekly => start.add_days(period as i64 * 7),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingDueDateOverride {
    pub period: u32,
    pub due_date: String,
    #[serde(default)]
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingRateOverride {
    pub effective_date: String,
    pub annual_rate_bps: i64,
    #[serde(default)]
    pub label: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingPaymentOverride {
    pub period: u32,
    pub payment_cents: i64,
    #[serde(default)]
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingBalanceMod {
    pub id: String,
    pub effective_date: String,
    /// Positive = principal advance / capitalization; negative = principal curtailment / forgiveness
    pub amount_cents: i64,
    #[serde(default)]
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingFeeItem {
    pub period: u32,
    pub fee_cents: i64,
    #[serde(default)]
    pub label: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingRefund {
    pub id: String,
    pub effective_date: String,
    pub amount_cents: i64,
    #[serde(default)]
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingDeposit {
    pub id: String,
    pub effective_date: String,
    #[serde(default)]
    pub clearing_date: Option<String>,
    pub amount_cents: i64,
    #[serde(default)]
    pub channel: String,
    #[serde(default = "default_true")]
    pub active: bool,
    #[serde(default)]
    pub is_adhoc_refund: bool,
    #[serde(default)]
    pub refunds: Vec<ServicingRefund>,
    #[serde(default)]
    pub note: String,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingLoanInput {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub start_date: String,
    pub snapshot_date: String,
    pub principal_cents: i64,
    pub annual_rate_bps: i64,
    pub term_months: u32,
    #[serde(default)]
    pub term_extension_months: u32,
    #[serde(default)]
    pub origination_fee_cents: i64,
    pub billing_model: BillingModel,
    pub allocation_strategy: AllocationStrategy,
    pub convention: DayCountConvention,
    pub rounding_mode: RoundingMode,
    /// Priority order for CustomOrder strategy: e.g. ["FEES","INTEREST","PRINCIPAL"] or ["INTEREST","PRINCIPAL","FEES"]
    #[serde(default)]
    pub custom_waterfall: Vec<String>,
    #[serde(default)]
    pub rate_overrides: Vec<ServicingRateOverride>,
    #[serde(default)]
    pub payment_overrides: Vec<ServicingPaymentOverride>,
    #[serde(default)]
    pub balance_modifications: Vec<ServicingBalanceMod>,
    #[serde(default)]
    pub per_term_fees: Vec<ServicingFeeItem>,
    #[serde(default)]
    pub deposits: Vec<ServicingDeposit>,
    /// Payment frequency: MONTHLY (default), SEMI_MONTHLY, BI_WEEKLY, WEEKLY
    #[serde(default)]
    pub payment_frequency: PaymentFrequency,
    /// Number of initial interest-only periods (0 = standard amortizing from period 1)
    #[serde(default)]
    pub interest_only_periods: u32,
    /// Optional balloon principal balance due at maturity
    #[serde(default)]
    pub balloon_payment_cents: Option<i64>,
    /// Optional adjustable-rate floor & cap (bps) enforced on mid-loan rate overrides
    #[serde(default)]
    pub rate_floor_bps: Option<i64>,
    #[serde(default)]
    pub rate_cap_bps: Option<i64>,
    /// Payment holiday / skipped periods (zero scheduled payment; accrued interest deferred without neg-amort)
    #[serde(default)]
    pub skipped_periods: Vec<u32>,
    /// Mid-loan due-date shifts for specific periods
    #[serde(default)]
    pub due_date_overrides: Vec<ServicingDueDateOverride>,
    /// Apply excess cash beyond open bills directly to principal curtailment
    #[serde(default)]
    pub convert_excess_to_principal: bool,
    /// Pre-bill open window in days before due date (0 = opens on due date)
    #[serde(default)]
    pub pre_bill_days: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BillPaymentSlice {
    pub deposit_id: String,
    pub effective_date: String,
    pub allocated_fees_cents: i64,
    pub allocated_interest_cents: i64,
    pub allocated_principal_cents: i64,
    pub total_cents: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServicingBill {
    pub bill_no: u32,
    pub period_start: String,
    pub open_date: String,
    pub due_date: String,
    pub annual_rate_bps: i64,
    pub opening_balance_cents: i64,
    pub balance_mod_cents: i64,
    pub scheduled_interest_cents: i64,
    pub scheduled_fees_cents: i64,
    pub scheduled_principal_cents: i64,
    pub total_due_cents: i64,
    pub paid_interest_cents: i64,
    pub paid_fees_cents: i64,
    pub paid_principal_cents: i64,
    pub total_paid_cents: i64,
    pub remaining_due_cents: i64,
    pub closing_balance_cents: i64,
    /// PAID | PARTIAL | PAST_DUE | OPEN | UPCOMING
    pub status: String,
    pub days_past_due: i64,
    pub split_payment: bool,
    pub payments: Vec<BillPaymentSlice>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DepositBillAllocation {
    pub bill_no: u32,
    pub due_date: String,
    pub allocated_fees_cents: i64,
    pub allocated_interest_cents: i64,
    pub allocated_principal_cents: i64,
    pub total_cents: i64,
    pub bill_remaining_after_cents: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DepositAllocationTrace {
    pub deposit_id: String,
    pub effective_date: String,
    pub channel: String,
    pub note: String,
    pub gross_amount_cents: i64,
    pub refunded_cents: i64,
    pub net_applied_cents: i64,
    pub excess_to_principal_cents: i64,
    pub unallocated_excess_cents: i64,
    pub allocated_fees_cents: i64,
    pub allocated_interest_cents: i64,
    pub allocated_principal_cents: i64,
    pub loan_principal_before_cents: i64,
    pub loan_principal_after_cents: i64,
    pub bills_touched: Vec<u32>,
    pub bill_allocations: Vec<DepositBillAllocation>,
    pub refunds: Vec<ServicingRefund>,
    pub active: bool,
    pub applied_as_of_snapshot: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServicingHighlights {
    pub billing_model: BillingModel,
    pub allocation_strategy: AllocationStrategy,
    pub is_paid_in_full: bool,
    pub is_past_due: bool,
    pub days_past_due: i64,
    pub has_open_bills: bool,
    pub open_bill_count: usize,
    pub has_overpayment: bool,
    pub overpayment_cents: i64,
    pub has_rate_overrides: bool,
    pub has_payment_overrides: bool,
    pub has_balance_modifications: bool,
    pub has_term_extension: bool,
    pub has_fees: bool,
    pub has_refunds: bool,
    pub payment_frequency: PaymentFrequency,
    pub has_interest_only: bool,
    pub has_balloon: bool,
    pub has_skipped_periods: bool,
    pub has_due_date_overrides: bool,
    pub has_pre_bill_days: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServicingSummary {
    pub regular_payment_cents: i64,
    pub remaining_principal_cents: i64,
    pub total_scheduled_interest_cents: i64,
    pub total_scheduled_fees_cents: i64,
    pub total_paid_cents: i64,
    pub total_paid_principal_cents: i64,
    pub total_paid_interest_cents: i64,
    pub total_paid_fees_cents: i64,
    pub total_refunded_cents: i64,
    pub total_past_due_cents: i64,
    pub unallocated_overpayment_cents: i64,
    pub payoff_quote_cents: i64,
    pub accrued_interest_to_snapshot_cents: i64,
    pub per_diem_micro_cents: i64,
    pub last_satisfied_bill_no: Option<u32>,
    pub next_upcoming_due_date: Option<String>,
    pub bills_paid: usize,
    pub bills_total: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServicingEvaluationReport {
    pub loan_id: String,
    pub loan_name: String,
    pub snapshot_date: String,
    pub highlights: ServicingHighlights,
    pub summary: ServicingSummary,
    pub tila: TilaDisclosure,
    pub bills: Vec<ServicingBill>,
    pub deposit_traces: Vec<DepositAllocationTrace>,
    pub markdown_explanation: String,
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

fn periodic_level_payment_cents(
    principal_cents: i64,
    annual_rate_bps: i64,
    periods: u32,
    freq: PaymentFrequency,
) -> i64 {
    if periods == 0 || principal_cents <= 0 {
        return 0;
    }
    if freq == PaymentFrequency::Monthly {
        return level_payment_cents(principal_cents, annual_rate_bps, periods);
    }
    if annual_rate_bps == 0 {
        return (principal_cents + periods as i64 - 1) / periods as i64;
    }
    let r = (annual_rate_bps as f64) / 10_000.0 / freq.periods_per_year();
    let n = periods as f64;
    let factor = (1.0 + r).powf(n);
    let pmt = if factor.is_finite() {
        (principal_cents as f64) * (r * factor) / (factor - 1.0)
    } else {
        (principal_cents as f64) * r
    };
    if !pmt.is_finite() || pmt < 0.0 || pmt > (i64::MAX as f64) {
        return 0;
    }
    pmt.round() as i64
}

pub fn evaluate_servicing_loan(input: &ServicingLoanInput) -> Result<ServicingEvaluationReport, String> {
    let start = Ymd::parse(&input.start_date)
        .ok_or_else(|| format!("Invalid startDate: {}", input.start_date))?;
    let snapshot = Ymd::parse(&input.snapshot_date)
        .ok_or_else(|| format!("Invalid snapshotDate: {}", input.snapshot_date))?;
    if !(1..=MAX_MONETARY_CENTS).contains(&input.principal_cents) {
        return Err(format!("principalCents must be 1..{}", MAX_MONETARY_CENTS));
    }
    if !(0..=MAX_MONETARY_CENTS).contains(&input.origination_fee_cents) {
        return Err(format!(
            "originationFeeCents must be 0..{}",
            MAX_MONETARY_CENTS
        ));
    }
    if !(0..=100_000).contains(&input.annual_rate_bps) {
        return Err("annualRateBps must be 0..100000".into());
    }
    let total_terms = input
        .term_months
        .checked_add(input.term_extension_months)
        .ok_or_else(|| "Total term months overflowed u32".to_string())?;
    if total_terms == 0 || total_terms > 360 {
        return Err("Total term months must be 1..360".into());
    }
    if input.interest_only_periods >= total_terms {
        return Err("interestOnlyPeriods must be less than total terms".into());
    }
    let balloon_cents = input.balloon_payment_cents.unwrap_or(0);
    if balloon_cents < 0 || balloon_cents >= input.principal_cents {
        return Err("balloonPaymentCents must be >= 0 and < principalCents".into());
    }

    // Fail closed on typos or duplicates in customWaterfall (never silently skip unknown buckets)
    if !input.custom_waterfall.is_empty() {
        let mut seen = std::collections::HashSet::new();
        for bucket in &input.custom_waterfall {
            match bucket.as_str() {
                "FEES" | "INTEREST" | "PRINCIPAL" => {
                    if !seen.insert(bucket.as_str()) {
                        return Err(format!(
                            "Duplicate customWaterfall bucket '{}'; each of FEES, INTEREST, PRINCIPAL may appear at most once",
                            bucket
                        ));
                    }
                }
                _ => {
                    return Err(format!(
                        "Invalid customWaterfall bucket '{}'; expected one of FEES, INTEREST, PRINCIPAL",
                        bucket
                    ));
                }
            }
        }
    }

    let clamp_rate = |bps: i64| -> i64 {
        let mut out = bps;
        if let Some(floor) = input.rate_floor_bps {
            out = out.max(floor);
        }
        if let Some(cap) = input.rate_cap_bps {
            out = out.min(cap);
        }
        out.clamp(0, 100_000)
    };

    // Parse and sort rate overrides (applying optional rate floor/cap collar)
    let mut rate_overrides: Vec<(Ymd, i64)> = Vec::new();
    for r in &input.rate_overrides {
        let d = Ymd::parse(&r.effective_date)
            .ok_or_else(|| format!("Invalid rate override date: {}", r.effective_date))?;
        if !(0..=100_000).contains(&r.annual_rate_bps) {
            return Err("Rate override annualRateBps out of bounds".into());
        }
        rate_overrides.push((d, clamp_rate(r.annual_rate_bps)));
    }
    rate_overrides.sort_by_key(|(d, _)| *d);

    let mut pay_override_map: HashMap<u32, i64> = HashMap::new();
    for po in &input.payment_overrides {
        if !(0..=MAX_MONETARY_CENTS).contains(&po.payment_cents) {
            return Err(format!(
                "Payment override must be 0..{}",
                MAX_MONETARY_CENTS
            ));
        }
        pay_override_map.insert(po.period, po.payment_cents);
    }

    let mut due_override_map: HashMap<u32, Ymd> = HashMap::new();
    for dov in &input.due_date_overrides {
        let d = Ymd::parse(&dov.due_date)
            .ok_or_else(|| format!("Invalid dueDate override for period {}", dov.period))?;
        due_override_map.insert(dov.period, d);
    }

    let skipped_set: std::collections::HashSet<u32> = input.skipped_periods.iter().copied().collect();

    let mut fee_map: HashMap<u32, i64> = HashMap::new();
    for f in &input.per_term_fees {
        if !(0..=MAX_MONETARY_CENTS).contains(&f.fee_cents) {
            return Err(format!("Per-term fee must be 0..{}", MAX_MONETARY_CENTS));
        }
        let entry = fee_map.entry(f.period).or_insert(0);
        *entry = checked_add_i64(*entry, f.fee_cents, "perTermFees")?;
        if *entry > MAX_MONETARY_CENTS {
            return Err(format!(
                "Combined per-term fees exceed {}",
                MAX_MONETARY_CENTS
            ));
        }
    }

    let mut bal_mods: Vec<(Ymd, i64)> = Vec::new();
    for bm in &input.balance_modifications {
        let d = Ymd::parse(&bm.effective_date)
            .ok_or_else(|| format!("Invalid balance mod date: {}", bm.effective_date))?;
        if !bm.amount_cents.checked_abs().is_some_and(|v| v <= MAX_MONETARY_CENTS) {
            return Err(format!(
                "Balance modification amount magnitude must be <= {}",
                MAX_MONETARY_CENTS
            ));
        }
        bal_mods.push((d, bm.amount_cents));
    }
    bal_mods.sort_by_key(|(d, _)| *d);

    let amortizing_terms = (total_terms - input.interest_only_periods).max(1);
    let amortizing_principal = (input.principal_cents - balloon_cents).max(0);
    let calc_pmt = |bal: i64, rate: i64, terms: u32| -> i64 {
        let amort_p = (bal - balloon_cents).max(0);
        let base_pmt = periodic_level_payment_cents(amort_p, rate, terms, input.payment_frequency);
        let balloon_int = if balloon_cents > 0 && rate > 0 {
            ((balloon_cents as f64) * (rate as f64) / 10_000.0 / input.payment_frequency.periods_per_year())
                .round() as i64
        } else {
            0
        };
        base_pmt + balloon_int
    };
    let base_rate = clamp_rate(input.annual_rate_bps);
    let initial_pmt = calc_pmt(input.principal_cents, base_rate, amortizing_terms);
    let mut current_pmt = initial_pmt;
    let mut current_rate = base_rate;
    let mut balance = input.principal_cents;
    let mut deferred_interest = 0i64;
    let _ = amortizing_principal;

    // 1. Generate schedule & bills (splitting accrual day-by-day across any mid-period rate or balance changes)
    let mut bills: Vec<ServicingBill> = Vec::with_capacity(total_terms as usize);
    let mut bill_dates: Vec<(Ymd, Ymd)> = Vec::with_capacity(total_terms as usize);
    let mut deferred_carried_after: Vec<i64> = Vec::with_capacity(total_terms as usize);
    let mut period_start = start;

    for period in 1..=total_terms {
        let default_due = input.payment_frequency.due_date_for_period(start, period);
        let due = *due_override_map.get(&period).unwrap_or(&default_due);
        if !(0..=9999).contains(&due.year) {
            return Err(format!(
                "Due date year {} for period {} exceeds supported 4-digit ISO year range (0000..=9999)",
                due.year, period
            ));
        }
        if due < period_start {
            return Err(format!(
                "Due date {} for period {} precedes period start {}",
                due, period, period_start
            ));
        }

        // Collect balance modifications falling in this period window, sorted chronologically
        let mut period_mods: Vec<(Ymd, i64)> = Vec::new();
        let mut mod_delta = 0i64;
        for &(md, amt) in &bal_mods {
            let in_window = if period == 1 {
                md >= period_start && md <= due
            } else {
                md > period_start && md <= due
            };
            if in_window && md <= snapshot {
                mod_delta = checked_add_i64(mod_delta, amt, "balanceModCents")?;
                period_mods.push((md, amt));
            }
        }
        let opening_before_mod = balance;

        // Accrue period interest day-by-day across both mid-period balance modifications and rate overrides
        let mut seg_bal = opening_before_mod;
        let mut seg_cursor = period_start;
        let mut period_accrued = 0i64;
        for &(md, amt) in &period_mods {
            if md > seg_cursor {
                if seg_bal > 0 {
                    let (seg_int, _) = accrue_across_rates(
                        seg_bal,
                        seg_cursor,
                        md,
                        base_rate,
                        &rate_overrides,
                        input.convention,
                        input.rounding_mode,
                    )?;
                    period_accrued = checked_add_i64(period_accrued, seg_int, "periodAccruedInterestCents")?;
                }
                seg_cursor = md;
            }
            seg_bal = checked_add_i64(seg_bal, amt, "openingBalanceCents")?.max(0);
            if seg_bal > MAX_MONETARY_CENTS {
                return Err(format!(
                    "Adjusted principal balance exceeds {}",
                    MAX_MONETARY_CENTS
                ));
            }
        }
        if due > seg_cursor && seg_bal > 0 {
            let (tail_int, _) = accrue_across_rates(
                seg_bal,
                seg_cursor,
                due,
                base_rate,
                &rate_overrides,
                input.convention,
                input.rounding_mode,
            )?;
            period_accrued = checked_add_i64(period_accrued, tail_int, "periodAccruedInterestCents")?;
        }

        let adjusted_balance = checked_add_i64(opening_before_mod, mod_delta, "openingBalanceCents")?.max(0);
        if adjusted_balance > MAX_MONETARY_CENTS {
            return Err(format!(
                "Adjusted principal balance exceeds {}",
                MAX_MONETARY_CENTS
            ));
        }
        balance = adjusted_balance;

        // Effective rate at period start (and re-amortize if rate or balance changed)
        let new_rate = rate_overrides
            .iter()
            .rev()
            .find(|(d, _)| *d <= period_start)
            .map(|(_, r)| *r)
            .unwrap_or(base_rate);
        if new_rate != current_rate || mod_delta != 0 {
            current_rate = new_rate;
            let rem_amort_terms = total_terms.saturating_sub(period.max(input.interest_only_periods + 1)) + 1;
            if balance > 0 && rem_amort_terms > 0 {
                current_pmt = calc_pmt(balance, current_rate, rem_amort_terms);
            }
        }
        let scheduled_fees = *fee_map.get(&period).unwrap_or(&0);
        let is_skipped = skipped_set.contains(&period) && period < total_terms;
        let is_io = period <= input.interest_only_periods;

        let (scheduled_interest, scheduled_principal) = if is_skipped {
            // Payment holiday: defer accrued interest cleanly without negative amortization
            deferred_interest = checked_add_i64(deferred_interest, period_accrued, "deferredInterestCents")?;
            (0i64, 0i64)
        } else {
            let total_int = checked_add_i64(period_accrued, deferred_interest, "scheduledInterestCents")?;
            deferred_interest = 0;
            let prin = if period == total_terms {
                balance
            } else if is_io {
                0
            } else {
                let target_pmt = *pay_override_map.get(&period).unwrap_or(&current_pmt);
                let max_non_balloon = (balance - balloon_cents).max(0);
                // When balloon is active, interest on balloon is part of periodic interest;
                // principal amortization targets (balance - balloon).
                (target_pmt - period_accrued).max(0).min(max_non_balloon)
            };
            (total_int, prin)
        };
        let closing = (balance - scheduled_principal).max(0);
        let total_due = checked_add_i64(
            checked_add_i64(scheduled_interest, scheduled_fees, "totalDueCents")?,
            scheduled_principal,
            "totalDueCents",
        )?;

        let open_ymd = if input.pre_bill_days > 0 {
            let shifted = due.add_days(-(input.pre_bill_days as i64));
            if shifted < period_start { period_start } else { shifted }
        } else {
            due
        };
        if !(0..=9999).contains(&open_ymd.year) {
            return Err(format!(
                "Open date year {} for period {} exceeds supported 4-digit ISO year range (0000..=9999)",
                open_ymd.year, period
            ));
        }
        bill_dates.push((open_ymd, due));
        deferred_carried_after.push(deferred_interest);

        bills.push(ServicingBill {
            bill_no: period,
            period_start: period_start.to_iso(),
            open_date: open_ymd.to_iso(),
            due_date: due.to_iso(),
            annual_rate_bps: current_rate,
            opening_balance_cents: opening_before_mod,
            balance_mod_cents: mod_delta,
            scheduled_interest_cents: scheduled_interest,
            scheduled_fees_cents: scheduled_fees,
            scheduled_principal_cents: scheduled_principal,
            total_due_cents: total_due,
            paid_interest_cents: 0,
            paid_fees_cents: 0,
            paid_principal_cents: 0,
            total_paid_cents: 0,
            remaining_due_cents: total_due,
            closing_balance_cents: closing,
            status: "UPCOMING".into(),
            days_past_due: 0,
            split_payment: false,
            payments: Vec::new(),
        });

        balance = closing;
        period_start = due;
    }

    // Build TILA disclosure from ORIGINATION terms ONLY per 12 CFR § 1026.17(b) & § 1026.4(c)(2):
    // excludes late/default fees (`per_term_fees`) and post-origination servicing changes
    // (`rate_overrides`, `balance_modifications`, `skipped_periods`, `term_extension_months`).
    let orig_terms = input.term_months.max(1);
    let orig_amort_terms = orig_terms.saturating_sub(input.interest_only_periods).max(1);
    let orig_pmt = calc_pmt(input.principal_cents, base_rate, orig_amort_terms);
    let mut tila_bal = input.principal_cents;
    let mut tila_pstart = start;
    let mut tila_rows: Vec<TilaPaymentRow> = Vec::with_capacity(orig_terms as usize);
    for period in 1..=orig_terms {
        let default_due = input.payment_frequency.due_date_for_period(start, period);
        let due = *due_override_map.get(&period).unwrap_or(&default_due);
        let int_c = try_interest_cents_for_interval(
            tila_bal,
            base_rate,
            tila_pstart,
            due,
            input.convention,
            input.rounding_mode,
        )?;
        let is_io = period <= input.interest_only_periods;
        let prin_c = if period == orig_terms {
            tila_bal
        } else if is_io {
            0
        } else {
            let max_non_balloon = (tila_bal - balloon_cents).max(0);
            (orig_pmt - int_c).max(0).min(max_non_balloon)
        };
        let closing_c = (tila_bal - prin_c).max(0);
        let pmt_c = checked_add_i64(int_c, prin_c, "tilaPaymentCents")?;
        tila_rows.push(TilaPaymentRow {
            payment_number: period,
            payment_date: due.to_iso(),
            payment_amount_cents: pmt_c,
            principal_cents: prin_c,
            interest_cents: int_c,
            fees_cents: 0,
            balance_cents: closing_c,
        });
        tila_bal = closing_c;
        tila_pstart = due;
    }
    let tila = generate_tila_disclosure_dated(
        start,
        input.principal_cents,
        input.origination_fee_cents,
        tila_rows,
        input.payment_frequency.periods_per_year(),
    )?;

    // Sum ONLY balance modifications effective on or before `snapshot` so future events never leak into past snapshots
    let mut mod_cents_as_of_snapshot = 0i64;
    for &(md, amt) in &bal_mods {
        if md <= snapshot {
            mod_cents_as_of_snapshot =
                checked_add_i64(mod_cents_as_of_snapshot, amt, "modCentsAsOfSnapshot")?;
        }
    }

    // 2. Sort active deposits chronologically and apply up to snapshot_date
    let mut indexed_deposits: Vec<(Ymd, usize, &ServicingDeposit)> = Vec::new();
    for (idx, dep) in input.deposits.iter().enumerate() {
        let eff = Ymd::parse(&dep.effective_date)
            .ok_or_else(|| format!("Invalid deposit date for {}", dep.id))?;
        if dep.active && !dep.is_adhoc_refund && eff < start {
            return Err(format!(
                "Deposit {} ({}) precedes loan startDate {}",
                dep.id, eff, start
            ));
        }
        if !(1..=MAX_MONETARY_CENTS).contains(&dep.amount_cents) {
            return Err(format!(
                "Deposit {} amount must be 1..{}",
                dep.id, MAX_MONETARY_CENTS
            ));
        }
        for r in &dep.refunds {
            if !(0..=MAX_MONETARY_CENTS).contains(&r.amount_cents) {
                return Err(format!(
                    "Refund {} amount must be 0..={}",
                    r.id, MAX_MONETARY_CENTS
                ));
            }
        }
        indexed_deposits.push((eff, idx, dep));
    }
    indexed_deposits.sort_by_key(|(d, idx, _)| (*d, *idx));

    let waterfall: Vec<String> = if input.custom_waterfall.is_empty() {
        vec!["FEES".into(), "INTEREST".into(), "PRINCIPAL".into()]
    } else {
        input.custom_waterfall.clone()
    };

    let mut deposit_traces: Vec<DepositAllocationTrace> = Vec::with_capacity(indexed_deposits.len());
    let mut total_refunded_cents = 0i64;
    let mut total_overpayment_cents = 0i64;
    let mut total_excess_principal = 0i64;

    // DSI-specific chronological ledger state (populated when billing_model == DailySimpleInterest)
    let mut dsi_principal = input.principal_cents;
    let mut dsi_unpaid_interest = 0i64;
    let mut dsi_cursor = start;
    let mut dsi_bal_mod_idx = 0usize;

    if input.billing_model == BillingModel::DailySimpleInterest {
        let advance_dsi_to = |target: Ymd,
                              principal: &mut i64,
                              unpaid_interest: &mut i64,
                              cursor: &mut Ymd,
                              mod_idx: &mut usize|
         -> Result<(), String> {
            while *mod_idx < bal_mods.len() && bal_mods[*mod_idx].0 <= target {
                let (md, amt) = bal_mods[*mod_idx];
                if md > *cursor {
                    if *principal > 0 {
                        let (acc, _) = accrue_across_rates(
                            *principal,
                            *cursor,
                            md,
                            base_rate,
                            &rate_overrides,
                            input.convention,
                            input.rounding_mode,
                        )?;
                        *unpaid_interest = checked_add_i64(*unpaid_interest, acc, "dsiUnpaidInterestCents")?;
                    }
                    *cursor = md;
                }
                let next_p = checked_add_i64(*principal, amt, "dsiPrincipalCents")?.max(0);
                if next_p > MAX_MONETARY_CENTS {
                    return Err(format!("Adjusted DSI principal exceeds {}", MAX_MONETARY_CENTS));
                }
                *principal = next_p;
                *mod_idx += 1;
            }
            if target > *cursor && *principal > 0 {
                let (acc, _) = accrue_across_rates(
                    *principal,
                    *cursor,
                    target,
                    base_rate,
                    &rate_overrides,
                    input.convention,
                    input.rounding_mode,
                )?;
                *unpaid_interest = checked_add_i64(*unpaid_interest, acc, "dsiUnpaidInterestCents")?;
                *cursor = target;
            } else if target > *cursor {
                *cursor = target;
            }
            Ok(())
        };

        for (eff, _, dep) in indexed_deposits {
            let active_refunds_as_of: Vec<ServicingRefund> = dep
                .refunds
                .iter()
                .filter(|r| Ymd::parse(&r.effective_date).map(|d| d <= snapshot).unwrap_or(false))
                .cloned()
                .collect();
            let mut refunded_as_of = 0i64;
            for r in &active_refunds_as_of {
                refunded_as_of = checked_add_i64(refunded_as_of, r.amount_cents.max(0), "refundedCents")?;
            }
            let net_cash = (dep.amount_cents - refunded_as_of).max(0);
            let applied_now = dep.active && !dep.is_adhoc_refund && eff <= snapshot;
            if applied_now {
                total_refunded_cents = checked_add_i64(total_refunded_cents, refunded_as_of, "totalRefundedCents")?;
            }

            if !applied_now || net_cash == 0 {
                deposit_traces.push(DepositAllocationTrace {
                    deposit_id: dep.id.clone(),
                    effective_date: eff.to_iso(),
                    channel: dep.channel.clone(),
                    note: dep.note.clone(),
                    gross_amount_cents: dep.amount_cents,
                    refunded_cents: refunded_as_of,
                    net_applied_cents: 0,
                    excess_to_principal_cents: 0,
                    unallocated_excess_cents: 0,
                    allocated_fees_cents: 0,
                    allocated_interest_cents: 0,
                    allocated_principal_cents: 0,
                    loan_principal_before_cents: dsi_principal,
                    loan_principal_after_cents: dsi_principal,
                    bills_touched: Vec::new(),
                    bill_allocations: Vec::new(),
                    refunds: active_refunds_as_of,
                    active: dep.active,
                    applied_as_of_snapshot: applied_now,
                });
                continue;
            }

            advance_dsi_to(
                eff,
                &mut dsi_principal,
                &mut dsi_unpaid_interest,
                &mut dsi_cursor,
                &mut dsi_bal_mod_idx,
            )?;

            let loan_prin_before = dsi_principal;
            let mut remaining = net_cash;
            let mut dep_fees = 0i64;
            let mut dep_int = 0i64;
            let mut dep_prin = 0i64;
            let mut touched: Vec<u32> = Vec::new();
            let mut bill_allocs: Vec<DepositBillAllocation> = Vec::new();

            let dsi_order: Vec<&str> = if input.allocation_strategy == AllocationStrategy::CustomOrder {
                waterfall.iter().map(|s| s.as_str()).collect()
            } else {
                vec!["FEES", "INTEREST", "PRINCIPAL"]
            };

            for bucket in dsi_order {
                if remaining <= 0 {
                    break;
                }
                match bucket {
                    "FEES" => {
                        for (bi, b) in bills.iter_mut().enumerate() {
                            if remaining <= 0 {
                                break;
                            }
                            let (open_ymd, due_ymd) = bill_dates[bi];
                            if due_ymd > eff && open_ymd > eff {
                                continue;
                            }
                            let fee_due = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                            if fee_due == 0 {
                                continue;
                            }
                            let pf = remaining.min(fee_due);
                            remaining -= pf;
                            b.paid_fees_cents = checked_add_i64(b.paid_fees_cents, pf, "paidFeesCents")?;
                            b.total_paid_cents = checked_add_i64(b.total_paid_cents, pf, "billTotalPaidCents")?;
                            b.remaining_due_cents -= pf;
                            b.payments.push(BillPaymentSlice {
                                deposit_id: dep.id.clone(),
                                effective_date: eff.to_iso(),
                                allocated_fees_cents: pf,
                                allocated_interest_cents: 0,
                                allocated_principal_cents: 0,
                                total_cents: pf,
                            });
                            dep_fees = checked_add_i64(dep_fees, pf, "depositFeesCents")?;
                            if !touched.contains(&b.bill_no) {
                                touched.push(b.bill_no);
                            }
                            bill_allocs.push(DepositBillAllocation {
                                bill_no: b.bill_no,
                                due_date: b.due_date.clone(),
                                allocated_fees_cents: pf,
                                allocated_interest_cents: 0,
                                allocated_principal_cents: 0,
                                total_cents: pf,
                                bill_remaining_after_cents: b.remaining_due_cents,
                            });
                        }
                    }
                    "INTEREST" => {
                        let pi = remaining.min(dsi_unpaid_interest);
                        dsi_unpaid_interest -= pi;
                        remaining -= pi;
                        dep_int = checked_add_i64(dep_int, pi, "depositInterestCents")?;
                    }
                    "PRINCIPAL" => {
                        let pp = remaining.min(dsi_principal);
                        dsi_principal -= pp;
                        remaining -= pp;
                        dep_prin = checked_add_i64(dep_prin, pp, "depositPrincipalCents")?;
                    }
                    _ => unreachable!("customWaterfall validated upfront"),
                }
            }

            // Reconcile applied interest + principal cash against scheduled bill obligations for status/delinquency tracking
            let mut bill_budget = checked_add_i64(dep_int, dep_prin, "dsiBillBudgetCents")?;
            let bill_order: Vec<usize> = match input.allocation_strategy {
                AllocationStrategy::Lifo => {
                    let mut due_now: Vec<usize> = (0..bills.len())
                        .filter(|&i| {
                            bills[i].remaining_due_cents > 0
                                && bills[i].due_date.as_str() <= input.snapshot_date.as_str()
                        })
                        .rev()
                        .collect();
                    let mut future: Vec<usize> = (0..bills.len())
                        .filter(|&i| {
                            bills[i].remaining_due_cents > 0
                                && bills[i].due_date.as_str() > input.snapshot_date.as_str()
                        })
                        .collect();
                    due_now.append(&mut future);
                    due_now
                }
                _ => (0..bills.len()).filter(|&i| bills[i].remaining_due_cents > 0).collect(),
            };
            for bi in bill_order {
                if bill_budget <= 0 {
                    break;
                }
                let b = &mut bills[bi];
                let i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                let p_rem = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                let pi = bill_budget.min(i_rem);
                bill_budget -= pi;
                let pp = bill_budget.min(p_rem);
                bill_budget -= pp;
                let spent = checked_add_i64(pi, pp, "dsiBillSpentCents")?;
                if spent > 0 {
                    b.paid_interest_cents = checked_add_i64(b.paid_interest_cents, pi, "paidInterestCents")?;
                    b.paid_principal_cents = checked_add_i64(b.paid_principal_cents, pp, "paidPrincipalCents")?;
                    b.total_paid_cents = checked_add_i64(b.total_paid_cents, spent, "billTotalPaidCents")?;
                    b.remaining_due_cents -= spent;
                    if let Some(last_slice) = b.payments.last_mut().filter(|s| s.deposit_id == dep.id) {
                        last_slice.allocated_interest_cents =
                            checked_add_i64(last_slice.allocated_interest_cents, pi, "sliceIntCents")?;
                        last_slice.allocated_principal_cents =
                            checked_add_i64(last_slice.allocated_principal_cents, pp, "slicePrinCents")?;
                        last_slice.total_cents = checked_add_i64(last_slice.total_cents, spent, "sliceTotalCents")?;
                    } else {
                        b.payments.push(BillPaymentSlice {
                            deposit_id: dep.id.clone(),
                            effective_date: eff.to_iso(),
                            allocated_fees_cents: 0,
                            allocated_interest_cents: pi,
                            allocated_principal_cents: pp,
                            total_cents: spent,
                        });
                    }
                    if !touched.contains(&b.bill_no) {
                        touched.push(b.bill_no);
                    }
                    if let Some(existing) = bill_allocs.iter_mut().find(|a| a.bill_no == b.bill_no) {
                        existing.allocated_interest_cents =
                            checked_add_i64(existing.allocated_interest_cents, pi, "billAllocInterestCents")?;
                        existing.allocated_principal_cents =
                            checked_add_i64(existing.allocated_principal_cents, pp, "billAllocPrincipalCents")?;
                        existing.total_cents = checked_add_i64(existing.total_cents, spent, "billAllocTotalCents")?;
                        existing.bill_remaining_after_cents = b.remaining_due_cents;
                    } else {
                        bill_allocs.push(DepositBillAllocation {
                            bill_no: b.bill_no,
                            due_date: b.due_date.clone(),
                            allocated_fees_cents: 0,
                            allocated_interest_cents: pi,
                            allocated_principal_cents: pp,
                            total_cents: spent,
                            bill_remaining_after_cents: b.remaining_due_cents,
                        });
                    }
                }
            }

            let net_applied = checked_add_i64(
                checked_add_i64(dep_fees, dep_int, "netAppliedCents")?,
                dep_prin,
                "netAppliedCents",
            )?;
            total_overpayment_cents =
                checked_add_i64(total_overpayment_cents, remaining, "unallocatedOverpaymentCents")?;
            deposit_traces.push(DepositAllocationTrace {
                deposit_id: dep.id.clone(),
                effective_date: eff.to_iso(),
                channel: dep.channel.clone(),
                note: dep.note.clone(),
                gross_amount_cents: dep.amount_cents,
                refunded_cents: refunded_as_of,
                net_applied_cents: net_applied,
                excess_to_principal_cents: 0,
                unallocated_excess_cents: remaining,
                allocated_fees_cents: dep_fees,
                allocated_interest_cents: dep_int,
                allocated_principal_cents: dep_prin,
                loan_principal_before_cents: loan_prin_before,
                loan_principal_after_cents: dsi_principal,
                bills_touched: touched,
                bill_allocations: bill_allocs,
                refunds: active_refunds_as_of,
                active: dep.active,
                applied_as_of_snapshot: true,
            });
        }

        if snapshot >= dsi_cursor {
            advance_dsi_to(
                snapshot,
                &mut dsi_principal,
                &mut dsi_unpaid_interest,
                &mut dsi_cursor,
                &mut dsi_bal_mod_idx,
            )?;
        }
    } else {
        let mut running_loan_principal =
            checked_add_i64(input.principal_cents, mod_cents_as_of_snapshot, "runningLoanPrincipalCents")?.max(0);

        for (eff, _, dep) in indexed_deposits {
            let active_refunds_as_of: Vec<ServicingRefund> = dep
                .refunds
                .iter()
                .filter(|r| Ymd::parse(&r.effective_date).map(|d| d <= snapshot).unwrap_or(false))
                .cloned()
                .collect();
            let mut refunded_as_of = 0i64;
            for r in &active_refunds_as_of {
                refunded_as_of = checked_add_i64(refunded_as_of, r.amount_cents.max(0), "refundedCents")?;
            }
            let net_cash = (dep.amount_cents - refunded_as_of).max(0);
            let applied_now = dep.active && !dep.is_adhoc_refund && eff <= snapshot;
            if applied_now {
                total_refunded_cents = checked_add_i64(total_refunded_cents, refunded_as_of, "totalRefundedCents")?;
            }

            if !applied_now || net_cash == 0 {
                deposit_traces.push(DepositAllocationTrace {
                    deposit_id: dep.id.clone(),
                    effective_date: eff.to_iso(),
                    channel: dep.channel.clone(),
                    note: dep.note.clone(),
                    gross_amount_cents: dep.amount_cents,
                    refunded_cents: refunded_as_of,
                    net_applied_cents: 0,
                    excess_to_principal_cents: 0,
                    unallocated_excess_cents: 0,
                    allocated_fees_cents: 0,
                    allocated_interest_cents: 0,
                    allocated_principal_cents: 0,
                    loan_principal_before_cents: running_loan_principal,
                    loan_principal_after_cents: running_loan_principal,
                    bills_touched: Vec::new(),
                    bill_allocations: Vec::new(),
                    refunds: active_refunds_as_of,
                    active: dep.active,
                    applied_as_of_snapshot: applied_now,
                });
                continue;
            }

            let loan_prin_before = running_loan_principal;
            let mut remaining = net_cash;
            let mut dep_fees = 0i64;
            let mut dep_int = 0i64;
            let mut dep_prin = 0i64;
            let mut touched: Vec<u32> = Vec::new();
            let mut bill_allocs: Vec<DepositBillAllocation> = Vec::new();

            // Build bill traversal order based on AllocationStrategy.
            // When convert_excess_to_principal is enabled, only satisfy bills due by max(eff, snapshot)
            // so leftover cash curtails principal directly instead of pre-paying future interest.
            let bill_cutoff = if eff > snapshot { eff.to_iso() } else { input.snapshot_date.clone() };
            let open_indices: Vec<usize> = match input.allocation_strategy {
                AllocationStrategy::Fifo | AllocationStrategy::CustomOrder => (0..bills.len())
                    .filter(|&i| {
                        bills[i].remaining_due_cents > 0
                            && (!input.convert_excess_to_principal || bills[i].due_date <= bill_cutoff)
                    })
                    .collect(),
                AllocationStrategy::Lifo => {
                    // LIFO prioritizes most recent due/open bills up to snapshot first, then remaining newest-first
                    let mut due_now: Vec<usize> = (0..bills.len())
                        .filter(|&i| {
                            bills[i].remaining_due_cents > 0
                                && bills[i].due_date.as_str() <= input.snapshot_date.as_str()
                        })
                        .rev()
                        .collect();
                    let mut future: Vec<usize> = (0..bills.len())
                        .filter(|&i| {
                            bills[i].remaining_due_cents > 0
                                && bills[i].due_date.as_str() > input.snapshot_date.as_str()
                        })
                        .collect();
                    due_now.append(&mut future);
                    due_now
                }
                AllocationStrategy::EqualDistribution => (0..bills.len())
                    .filter(|&i| {
                        bills[i].remaining_due_cents > 0
                            && bills[i].due_date.as_str() <= input.snapshot_date.as_str()
                    })
                    .collect(),
            };

            if input.allocation_strategy == AllocationStrategy::EqualDistribution && !open_indices.is_empty() {
                let n = open_indices.len() as i64;
                let share = remaining / n;
                let mut extra = remaining % n;
                for &bi in &open_indices {
                    let mut budget = share + if extra > 0 { extra -= 1; 1 } else { 0 };
                    let b = &mut bills[bi];
                    let f_rem = b.scheduled_fees_cents - b.paid_fees_cents;
                    let i_rem = b.scheduled_interest_cents - b.paid_interest_cents;
                    let p_rem = b.scheduled_principal_cents - b.paid_principal_cents;
                    let pf = budget.min(f_rem);
                    budget -= pf;
                    let pi = budget.min(i_rem);
                    budget -= pi;
                    let pp = budget.min(p_rem);
                    let spent = pf + pi + pp;
                    if spent > 0 {
                        b.paid_fees_cents += pf;
                        b.paid_interest_cents += pi;
                        b.paid_principal_cents += pp;
                        b.total_paid_cents += spent;
                        b.remaining_due_cents -= spent;
                        b.payments.push(BillPaymentSlice {
                            deposit_id: dep.id.clone(),
                            effective_date: eff.to_iso(),
                            allocated_fees_cents: pf,
                            allocated_interest_cents: pi,
                            allocated_principal_cents: pp,
                            total_cents: spent,
                        });
                        dep_fees += pf;
                        dep_int += pi;
                        dep_prin += pp;
                        touched.push(b.bill_no);
                        bill_allocs.push(DepositBillAllocation {
                            bill_no: b.bill_no,
                            due_date: b.due_date.clone(),
                            allocated_fees_cents: pf,
                            allocated_interest_cents: pi,
                            allocated_principal_cents: pp,
                            total_cents: spent,
                            bill_remaining_after_cents: b.remaining_due_cents,
                        });
                        remaining -= spent;
                    }
                }
            }

            // Standard allocation (and sweep any leftover from EqualDistribution across open bills FIFO)
            let sweep_indices: Vec<usize> = if input.allocation_strategy == AllocationStrategy::EqualDistribution {
                (0..bills.len()).filter(|&i| bills[i].remaining_due_cents > 0).collect()
            } else {
                open_indices
            };

            for bi in sweep_indices {
                if remaining <= 0 {
                    break;
                }
                let b = &mut bills[bi];
                if b.remaining_due_cents <= 0 {
                    continue;
                }
                let mut pf = 0i64;
                let mut pi = 0i64;
                let mut pp = 0i64;
                let order: &[String] = if input.allocation_strategy == AllocationStrategy::CustomOrder {
                    &waterfall
                } else {
                    &[]
                };
                let steps_order = if order.is_empty() {
                    ["FEES", "INTEREST", "PRINCIPAL"].as_slice()
                } else {
                    &[]
                };

                let mut apply_bucket = |bucket: &str, rem: &mut i64| match bucket {
                    "FEES" => {
                        let due = b.scheduled_fees_cents - b.paid_fees_cents - pf;
                        let pay = (*rem).min(due.max(0));
                        pf += pay;
                        *rem -= pay;
                    }
                    "INTEREST" => {
                        let due = b.scheduled_interest_cents - b.paid_interest_cents - pi;
                        let pay = (*rem).min(due.max(0));
                        pi += pay;
                        *rem -= pay;
                    }
                    "PRINCIPAL" => {
                        let due = b.scheduled_principal_cents - b.paid_principal_cents - pp;
                        let pay = (*rem).min(due.max(0));
                        pp += pay;
                        *rem -= pay;
                    }
                    _ => unreachable!("customWaterfall validated upfront"),
                };

                if !order.is_empty() {
                    for bucket in order {
                        apply_bucket(bucket.as_str(), &mut remaining);
                    }
                } else {
                    for &bucket in steps_order {
                        apply_bucket(bucket, &mut remaining);
                    }
                }

                let spent = checked_add_i64(
                    checked_add_i64(pf, pi, "billSpentCents")?,
                    pp,
                    "billSpentCents",
                )?;
                if spent > 0 {
                    b.paid_fees_cents = checked_add_i64(b.paid_fees_cents, pf, "paidFeesCents")?;
                    b.paid_interest_cents = checked_add_i64(b.paid_interest_cents, pi, "paidInterestCents")?;
                    b.paid_principal_cents = checked_add_i64(b.paid_principal_cents, pp, "paidPrincipalCents")?;
                    b.total_paid_cents = checked_add_i64(b.total_paid_cents, spent, "billTotalPaidCents")?;
                    b.remaining_due_cents -= spent;
                    b.payments.push(BillPaymentSlice {
                        deposit_id: dep.id.clone(),
                        effective_date: eff.to_iso(),
                        allocated_fees_cents: pf,
                        allocated_interest_cents: pi,
                        allocated_principal_cents: pp,
                        total_cents: spent,
                    });
                    dep_fees = checked_add_i64(dep_fees, pf, "depositFeesCents")?;
                    dep_int = checked_add_i64(dep_int, pi, "depositInterestCents")?;
                    dep_prin = checked_add_i64(dep_prin, pp, "depositPrincipalCents")?;
                    if !touched.contains(&b.bill_no) {
                        touched.push(b.bill_no);
                    }
                    if let Some(existing) = bill_allocs.iter_mut().find(|a| a.bill_no == b.bill_no) {
                        existing.allocated_fees_cents =
                            checked_add_i64(existing.allocated_fees_cents, pf, "billAllocFeesCents")?;
                        existing.allocated_interest_cents =
                            checked_add_i64(existing.allocated_interest_cents, pi, "billAllocInterestCents")?;
                        existing.allocated_principal_cents =
                            checked_add_i64(existing.allocated_principal_cents, pp, "billAllocPrincipalCents")?;
                        existing.total_cents = checked_add_i64(existing.total_cents, spent, "billAllocTotalCents")?;
                        existing.bill_remaining_after_cents = b.remaining_due_cents;
                    } else {
                        bill_allocs.push(DepositBillAllocation {
                            bill_no: b.bill_no,
                            due_date: b.due_date.clone(),
                            allocated_fees_cents: pf,
                            allocated_interest_cents: pi,
                            allocated_principal_cents: pp,
                            total_cents: spent,
                            bill_remaining_after_cents: b.remaining_due_cents,
                        });
                    }
                }
            }

            // Optional excess-to-principal conversion when all open bills are paid
            let mut dep_excess_prin = 0i64;
            if remaining > 0 && input.convert_excess_to_principal {
                let mut already_paid_prin = 0i64;
                for b in &bills {
                    already_paid_prin =
                        checked_add_i64(already_paid_prin, b.paid_principal_cents, "alreadyPaidPrincipalCents")?;
                }
                let base_prin = checked_add_i64(input.principal_cents, mod_cents_as_of_snapshot, "excessPrincipalBase")?;
                let paid_so_far = checked_add_i64(already_paid_prin, total_excess_principal, "excessPrincipalPaid")?;
                let rem_prin_now = checked_sub_i64(base_prin, paid_so_far, "remainingPrincipalForExcess")?.max(0);
                dep_excess_prin = remaining.min(rem_prin_now);
                remaining -= dep_excess_prin;
                total_excess_principal =
                    checked_add_i64(total_excess_principal, dep_excess_prin, "totalExcessPrincipalCents")?;
                dep_prin = checked_add_i64(dep_prin, dep_excess_prin, "depositPrincipalCents")?;
            }
            running_loan_principal = (running_loan_principal - dep_prin).max(0);
            total_overpayment_cents =
                checked_add_i64(total_overpayment_cents, remaining, "unallocatedOverpaymentCents")?;
            deposit_traces.push(DepositAllocationTrace {
                deposit_id: dep.id.clone(),
                effective_date: eff.to_iso(),
                channel: dep.channel.clone(),
                note: dep.note.clone(),
                gross_amount_cents: dep.amount_cents,
                refunded_cents: refunded_as_of,
                net_applied_cents: net_cash - remaining,
                excess_to_principal_cents: dep_excess_prin,
                unallocated_excess_cents: remaining,
                allocated_fees_cents: dep_fees,
                allocated_interest_cents: dep_int,
                allocated_principal_cents: dep_prin,
                loan_principal_before_cents: loan_prin_before,
                loan_principal_after_cents: running_loan_principal,
                bills_touched: touched,
                bill_allocations: bill_allocs,
                refunds: active_refunds_as_of,
                active: dep.active,
                applied_as_of_snapshot: true,
            });
        }
    }

    // 3. Classify bill statuses as of snapshot_date & compute highlights/payoff
    let mut max_days_past_due = 0i64;
    let mut total_past_due_cents = 0i64;
    let mut open_bill_count = 0usize;
    let mut bills_paid = 0usize;
    let mut last_satisfied_bill_no = None;
    let mut next_upcoming_due_date = None;

    for (b, &(open_ymd, due_ymd)) in bills.iter_mut().zip(bill_dates.iter()) {
        b.split_payment = b.payments.len() > 1;
        if b.remaining_due_cents == 0 {
            b.status = "PAID".into();
            bills_paid += 1;
            last_satisfied_bill_no = Some(b.bill_no);
        } else if due_ymd < snapshot {
            let dpd = days_between_convention(due_ymd, snapshot, DayCountConvention::ActualActual).max(0);
            b.days_past_due = dpd;
            if dpd > max_days_past_due {
                max_days_past_due = dpd;
            }
            total_past_due_cents =
                checked_add_i64(total_past_due_cents, b.remaining_due_cents, "totalPastDueCents")?;
            open_bill_count += 1;
            b.status = if b.total_paid_cents > 0 {
                "PARTIAL".into()
            } else {
                "PAST_DUE".into()
            };
        } else if open_ymd <= snapshot {
            open_bill_count += 1;
            b.status = if b.total_paid_cents > 0 {
                "PARTIAL".into()
            } else {
                "OPEN".into()
            };
            if next_upcoming_due_date.is_none() {
                next_upcoming_due_date = Some(b.due_date.clone());
            }
        } else {
            b.status = if b.total_paid_cents > 0 {
                "PARTIAL".into()
            } else {
                "UPCOMING".into()
            };
            if next_upcoming_due_date.is_none() {
                next_upcoming_due_date = Some(b.due_date.clone());
            }
        }
    }

    let mut total_paid_principal = 0i64;
    let mut total_paid_interest = 0i64;
    let mut total_paid_fees = 0i64;
    for d in deposit_traces.iter().filter(|d| d.applied_as_of_snapshot) {
        total_paid_principal =
            checked_add_i64(total_paid_principal, d.allocated_principal_cents, "totalPaidPrincipalCents")?;
        total_paid_interest =
            checked_add_i64(total_paid_interest, d.allocated_interest_cents, "totalPaidInterestCents")?;
        total_paid_fees =
            checked_add_i64(total_paid_fees, d.allocated_fees_cents, "totalPaidFeesCents")?;
    }
    let mut total_scheduled_interest_cents = 0i64;
    let mut total_scheduled_fees_cents = 0i64;
    let mut unpaid_fees_now = 0i64;
    for (b, &(_, due_ymd)) in bills.iter().zip(bill_dates.iter()) {
        total_scheduled_interest_cents = checked_add_i64(
            total_scheduled_interest_cents,
            b.scheduled_interest_cents,
            "totalScheduledInterestCents",
        )?;
        total_scheduled_fees_cents = checked_add_i64(
            total_scheduled_fees_cents,
            b.scheduled_fees_cents,
            "totalScheduledFeesCents",
        )?;
        if due_ymd <= snapshot {
            unpaid_fees_now = checked_add_i64(
                unpaid_fees_now,
                (b.scheduled_fees_cents - b.paid_fees_cents).max(0),
                "unpaidFeesCents",
            )?;
        }
    }

    let active_rate_at_snapshot = rate_overrides
        .iter()
        .rev()
        .find(|(d, _)| *d <= snapshot)
        .map(|(_, r)| *r)
        .unwrap_or(base_rate);

    let (
        remaining_principal,
        accrued_interest_to_snapshot_cents,
        payoff_quote_cents,
        per_diem_micro_cents,
        prepaid_overpayment_refund,
    ) = if input.billing_model == BillingModel::DailySimpleInterest {
            let per_diem = calculate_payoff_quote(
                dsi_principal,
                active_rate_at_snapshot,
                &snapshot.to_iso(),
                &snapshot.to_iso(),
                input.convention,
                input.rounding_mode,
                0,
            )?
            .per_diem_micro_cents;
            let payoff_total = checked_add_i64(
                checked_add_i64(dsi_principal, dsi_unpaid_interest, "payoffQuoteCents")?,
                unpaid_fees_now,
                "payoffQuoteCents",
            )?;
            (dsi_principal, dsi_unpaid_interest, payoff_total, per_diem, 0i64)
        } else {
            let rem_prin = checked_sub_i64(
                checked_add_i64(input.principal_cents, mod_cents_as_of_snapshot, "remainingPrincipalCents")?,
                total_paid_principal,
                "remainingPrincipalCents",
            )?
            .max(0);

            // Carry ALL unpaid billed interest on bills due <= snapshot (never drop unpaid interest on partial payments)
            let mut unpaid_billed_interest = 0i64;
            let mut last_billed_idx: Option<usize> = None;
            for (idx, (b, &(_, due_ymd))) in bills.iter().zip(bill_dates.iter()).enumerate() {
                if due_ymd <= snapshot {
                    let rem_int = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                    unpaid_billed_interest =
                        checked_add_i64(unpaid_billed_interest, rem_int, "unpaidBilledInterestCents")?;
                    last_billed_idx = Some(idx);
                }
            }
            // Credit ALL unearned interest paid ahead across ALL bills due > snapshot (Issue #15 Case 3)
            let mut deferred_unpaid = if let Some(li) = last_billed_idx {
                deferred_carried_after[li]
            } else {
                0
            };
            let mut remaining_future_prepaid = 0i64;
            for (b, &(_, due_ymd)) in bills.iter().zip(bill_dates.iter()) {
                if due_ymd > snapshot {
                    remaining_future_prepaid = checked_add_i64(
                        remaining_future_prepaid,
                        b.paid_interest_cents,
                        "futurePrepaidInterestCents",
                    )?;
                }
            }
            if deferred_unpaid > 0 && remaining_future_prepaid > 0 {
                let offset = deferred_unpaid.min(remaining_future_prepaid);
                deferred_unpaid -= offset;
                remaining_future_prepaid -= offset;
            }
            unpaid_billed_interest =
                checked_add_i64(unpaid_billed_interest, deferred_unpaid, "unpaidBilledInterestCents")?;

            // Accrue stub interest from last billed due date (or start) to snapshot, net of prepaid future interest
            let accrual_anchor = last_billed_idx.map(|i| bill_dates[i].1).unwrap_or(start);
            let (stub_unpaid, excess_future_prepaid) = if snapshot > accrual_anchor && rem_prin > 0 {
                let (stub_gross, _) = accrue_across_rates(
                    rem_prin,
                    accrual_anchor,
                    snapshot,
                    base_rate,
                    &rate_overrides,
                    input.convention,
                    input.rounding_mode,
                )?;
                let offset = stub_gross.min(remaining_future_prepaid);
                (stub_gross - offset, remaining_future_prepaid - offset)
            } else {
                (0, remaining_future_prepaid)
            };

            let effective_rem_prin = (rem_prin - excess_future_prepaid).max(0);
            let prepaid_overpayment = (excess_future_prepaid - rem_prin).max(0);
            let total_accrued_unpaid =
                checked_add_i64(unpaid_billed_interest, stub_unpaid, "accruedInterestToSnapshotCents")?;
            let per_diem = calculate_payoff_quote(
                effective_rem_prin,
                active_rate_at_snapshot,
                &snapshot.to_iso(),
                &snapshot.to_iso(),
                input.convention,
                input.rounding_mode,
                0,
            )?
            .per_diem_micro_cents;
            let payoff_total = checked_add_i64(
                checked_add_i64(effective_rem_prin, total_accrued_unpaid, "payoffQuoteCents")?,
                unpaid_fees_now,
                "payoffQuoteCents",
            )?;
            (
                effective_rem_prin,
                total_accrued_unpaid,
                payoff_total,
                per_diem,
                prepaid_overpayment,
            )
        };

    // Issue #20: Never drop borrower overpayment when unearned future interest credit exceeds remaining principal
    let total_overpayment_cents = checked_add_i64(
        total_overpayment_cents,
        prepaid_overpayment_refund,
        "unallocatedOverpaymentCents",
    )?;

    let is_paid_in_full = if input.billing_model == BillingModel::DailySimpleInterest {
        remaining_principal == 0 && accrued_interest_to_snapshot_cents == 0 && unpaid_fees_now == 0
    } else {
        payoff_quote_cents == 0 && unpaid_fees_now == 0
    };

    // Issue #15 Case 4: Close remaining bills cleanly when the loan is paid off early so no bill shows PAST_DUE
    if is_paid_in_full {
        for b in &mut bills {
            if b.remaining_due_cents > 0 || b.days_past_due > 0 || b.status != "PAID" {
                b.remaining_due_cents = 0;
                b.days_past_due = 0;
                b.status = "PAID".into();
            }
        }
        bills_paid = bills.len();
        open_bill_count = 0;
        total_past_due_cents = 0;
        max_days_past_due = 0;
        last_satisfied_bill_no = bills.last().map(|b| b.bill_no);
        next_upcoming_due_date = None;
    } else if input.billing_model == BillingModel::DailySimpleInterest {
        // Issue #15 Case 1: At or past maturity, let the final bill carry any remaining DSI balance
        // (extra late-payment interest above the original schedule left owed after all bills were satisfied).
        if let Some(&(_, last_due)) = bill_dates.last() {
            if last_due <= snapshot {
                let mut sum_unpaid_bill_total = 0i64;
                for b in &bills {
                    sum_unpaid_bill_total = checked_add_i64(
                        sum_unpaid_bill_total,
                        b.remaining_due_cents,
                        "unpaidBillTotalCents",
                    )?;
                }
                let extra_total = (payoff_quote_cents - sum_unpaid_bill_total).max(0);
                if extra_total > 0 {
                    if let Some(last_bill) = bills.last_mut() {
                        let was_paid = last_bill.remaining_due_cents == 0;
                        last_bill.scheduled_interest_cents = checked_add_i64(
                            last_bill.scheduled_interest_cents,
                            extra_total,
                            "lastBillScheduledInterestCents",
                        )?;
                        last_bill.total_due_cents = checked_add_i64(
                            last_bill.total_due_cents,
                            extra_total,
                            "lastBillTotalDueCents",
                        )?;
                        last_bill.remaining_due_cents = checked_add_i64(
                            last_bill.remaining_due_cents,
                            extra_total,
                            "lastBillRemainingDueCents",
                        )?;
                        total_scheduled_interest_cents = checked_add_i64(
                            total_scheduled_interest_cents,
                            extra_total,
                            "totalScheduledInterestCents",
                        )?;
                        if last_due < snapshot {
                            let dpd = days_between_convention(
                                last_due,
                                snapshot,
                                DayCountConvention::ActualActual,
                            )
                            .max(0);
                            last_bill.days_past_due = dpd;
                            if dpd > max_days_past_due {
                                max_days_past_due = dpd;
                            }
                            total_past_due_cents = checked_add_i64(
                                total_past_due_cents,
                                extra_total,
                                "totalPastDueCents",
                            )?;
                            last_bill.status = if last_bill.total_paid_cents > 0 {
                                "PARTIAL".into()
                            } else {
                                "PAST_DUE".into()
                            };
                        } else {
                            last_bill.status = if last_bill.total_paid_cents > 0 {
                                "PARTIAL".into()
                            } else {
                                "OPEN".into()
                            };
                            if next_upcoming_due_date.is_none() {
                                next_upcoming_due_date = Some(last_bill.due_date.clone());
                            }
                        }
                        if was_paid {
                            bills_paid = bills_paid.saturating_sub(1);
                            open_bill_count += 1;
                            last_satisfied_bill_no = bills
                                .iter()
                                .rev()
                                .find(|b| b.remaining_due_cents == 0)
                                .map(|b| b.bill_no);
                        }
                    }
                }
            }
        }
    }

    let highlights = ServicingHighlights {
        billing_model: input.billing_model,
        allocation_strategy: input.allocation_strategy,
        is_paid_in_full,
        is_past_due: max_days_past_due > 0 && !is_paid_in_full,
        days_past_due: if is_paid_in_full { 0 } else { max_days_past_due },
        has_open_bills: open_bill_count > 0 && !is_paid_in_full,
        open_bill_count: if is_paid_in_full { 0 } else { open_bill_count },
        has_overpayment: total_overpayment_cents > 0,
        overpayment_cents: total_overpayment_cents,
        has_rate_overrides: !input.rate_overrides.is_empty(),
        has_payment_overrides: !input.payment_overrides.is_empty(),
        has_balance_modifications: !input.balance_modifications.is_empty(),
        has_term_extension: input.term_extension_months > 0,
        has_fees: !input.per_term_fees.is_empty() || input.origination_fee_cents > 0,
        has_refunds: total_refunded_cents > 0,
        payment_frequency: input.payment_frequency,
        has_interest_only: input.interest_only_periods > 0,
        has_balloon: balloon_cents > 0,
        has_skipped_periods: !input.skipped_periods.is_empty(),
        has_due_date_overrides: !input.due_date_overrides.is_empty(),
        has_pre_bill_days: input.pre_bill_days > 0,
    };

    let total_paid_cents = checked_add_i64(
        checked_add_i64(total_paid_principal, total_paid_interest, "totalPaidCents")?,
        total_paid_fees,
        "totalPaidCents",
    )?;
    let summary = ServicingSummary {
        regular_payment_cents: initial_pmt,
        remaining_principal_cents: remaining_principal,
        total_scheduled_interest_cents,
        total_scheduled_fees_cents,
        total_paid_cents,
        total_paid_principal_cents: total_paid_principal,
        total_paid_interest_cents: total_paid_interest,
        total_paid_fees_cents: total_paid_fees,
        total_refunded_cents,
        total_past_due_cents: if is_paid_in_full { 0 } else { total_past_due_cents },
        unallocated_overpayment_cents: total_overpayment_cents,
        payoff_quote_cents,
        accrued_interest_to_snapshot_cents,
        per_diem_micro_cents,
        last_satisfied_bill_no,
        next_upcoming_due_date: if is_paid_in_full { None } else { next_upcoming_due_date },
        bills_paid,
        bills_total: bills.len(),
    };

    let markdown_explanation = format!(
        "# Loan Servicing Summary — {} ({})\n\n\
        - **Snapshot Date:** `{}`\n\
        - **Contract Terms:** {} principal · {:.2}% initial note rate · {} months (+{} extension) · `{:?}` / `{:?}`\n\
        - **Allocation Strategy:** `{:?}` · **Day-Count:** `{:?}` · **Rounding:** `{:?}`\n\
        - **TILA Disclosure:** APR **{:.2}%** · Amount Financed **{}** · Finance Charge **{}** · Total of Payments **{}**\n\
        - **Current Status:** Remaining Principal **{}** · Bills Paid **{}/{}** · Past Due **{} ({}d)** · Payoff Quote **{}**\n",
        input.name,
        input.id,
        input.snapshot_date,
        fmt_usd(input.principal_cents),
        (input.annual_rate_bps as f64) / 100.0,
        input.term_months,
        input.term_extension_months,
        input.billing_model,
        input.convention,
        input.allocation_strategy,
        input.convention,
        input.rounding_mode,
        tila.annual_percentage_rate_pct,
        fmt_usd(tila.amount_financed_cents),
        fmt_usd(tila.finance_charge_cents),
        fmt_usd(tila.total_of_payments_cents),
        fmt_usd(summary.remaining_principal_cents),
        summary.bills_paid,
        summary.bills_total,
        fmt_usd(summary.total_past_due_cents),
        highlights.days_past_due,
        fmt_usd(summary.payoff_quote_cents),
    );

    Ok(ServicingEvaluationReport {
        loan_id: input.id.clone(),
        loan_name: input.name.clone(),
        snapshot_date: input.snapshot_date.clone(),
        highlights,
        summary,
        tila,
        bills,
        deposit_traces,
        markdown_explanation,
    })
}
