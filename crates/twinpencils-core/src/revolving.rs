//! Revolving credit, credit-card, and HELOC engine (pure deterministic Rust, zero new external deps).
//!
//! Covers:
//! - **Multi-bucket revolving cycle** (`PURCHASE`, `CASH_ADVANCE`, `BALANCE_TRANSFER`, `PROMO`):
//!   `AVERAGE_DAILY_BALANCE`, `DAILY_BALANCE`, `ADJUSTED_BALANCE`, and `PREVIOUS_BALANCE` balance methods;
//!   21-day grace period (12 CFR § 1026.5(b)(2)(ii)) & trailing interest;
//!   **CARD Act § 1666c / 12 CFR § 1026.53** payment allocation (excess above minimum strictly to highest-APR bucket);
//!   minimum payment, late-fee, and over-limit checks.
//! - **HELOC draw → repayment schedule**: credit-limit enforcement, draw period (IO or percent-of-balance),
//!   dated draws, variable rate resets, and full repayment-period amortization to `$0`.
//! - **Revolving account certification**: bucket conservation, CARD Act allocation monotonicity, and HELOC bounds.

use crate::calendar::{resolve_rate_millionths, RATE_MILLIONTHS_DENOM};
use crate::date::Ymd;
use crate::fixed_monthly::try_level_payment_cents_millionths;
use crate::rounding::{round_rational, RoundingMode};
use crate::{checked_add_i64, i128_to_i64_checked, MAX_MONETARY_CENTS};
use serde::{Deserialize, Serialize};

// ============================================================================
// 1. Multi-Bucket Revolving / Credit-Card Cycle (CARD Act 12 CFR § 1026.53)
// ============================================================================

/// Interest-bearing balance computation method for revolving credit cycles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RevolvingBalanceMethod {
    #[default]
    AverageDailyBalance,
    DailyBalance,
    AdjustedBalance,
    PreviousBalance,
}

/// Balance bucket classification on a revolving credit card account.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RevolvingBucketKind {
    #[default]
    Purchase,
    CashAdvance,
    BalanceTransfer,
    Promo,
}

/// Transaction kind occurring within a revolving billing cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RevolvingTxKind {
    #[default]
    Charge,
    Payment,
    Fee,
    Credit,
}

/// Opening state and terms for one APR bucket.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RevolvingBucketInput {
    pub id: String,
    #[serde(default)]
    pub kind: RevolvingBucketKind,
    #[serde(default)]
    pub opening_balance_cents: i64,
    #[serde(default = "crate::calendar::rate_not_given", skip_serializing_if = "crate::calendar::is_rate_not_given")]
    pub annual_rate_bps: i64,
    #[serde(default)]
    pub annual_rate_pct: Option<f64>,
    /// Defaults to `true` for `PURCHASE`, `false` for `CASH_ADVANCE` / `BALANCE_TRANSFER` / `PROMO`.
    #[serde(default)]
    pub grace_eligible: Option<bool>,
}

/// One dated transaction inside a revolving billing cycle.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RevolvingTransaction {
    pub date: String,
    pub kind: RevolvingTxKind,
    pub amount_cents: i64,
    /// Required for `CHARGE`, `FEE`, and `CREDIT`; optional/ignored for `PAYMENT` (uses CARD Act waterfall).
    #[serde(default)]
    pub bucket_id: Option<String>,
}

/// Input for [`evaluate_revolving_cycle`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RevolvingCycleInput {
    pub cycle_start_date: String,
    pub cycle_end_date: String,
    #[serde(default)]
    pub balance_method: RevolvingBalanceMethod,
    #[serde(default)]
    pub year_basis_days: Option<u32>,
    #[serde(default)]
    pub credit_limit_cents: Option<i64>,
    /// Prior statement balance used for grace-period eligibility (12 CFR § 1026.5(b)(2)(ii)).
    #[serde(default)]
    pub prior_statement_balance_cents: i64,
    /// What the lender owes the cardholder when the cycle starts: `creditBalanceCents` of the cycle before. Charges, fees and
    /// interest use it up first.
    #[serde(default)]
    pub opening_credit_balance_cents: i64,
    /// Prior cycle minimum payment due; payments >= this amount avoid late flag and define CARD Act excess threshold.
    #[serde(default)]
    pub prior_min_payment_due_cents: i64,
    /// True when the statement immediately preceding this cycle was paid in full on time.
    #[serde(default)]
    pub prior_statement_paid_in_full: bool,
    /// Minimum payment floor in cents for the new statement (default `2500` = $25.00).
    #[serde(default)]
    pub min_payment_floor_cents: Option<i64>,
    /// Minimum payment percentage of closing balance in bps (default `200` = 2%).
    #[serde(default)]
    pub min_payment_pct_bps: Option<i64>,
    #[serde(default)]
    pub rounding_mode: RoundingMode,
    pub buckets: Vec<RevolvingBucketInput>,
    #[serde(default)]
    pub transactions: Vec<RevolvingTransaction>,
}

/// Result summary for one APR bucket after closing the cycle.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevolvingBucketResult {
    pub id: String,
    pub kind: RevolvingBucketKind,
    pub annual_rate_bps: i64,
    pub grace_eligible: bool,
    pub grace_applied: bool,
    pub opening_balance_cents: i64,
    pub charges_cents: i64,
    pub fees_cents: i64,
    pub credits_cents: i64,
    pub payments_minimum_cents: i64,
    pub payments_excess_cents: i64,
    pub total_payments_cents: i64,
    /// Taken from the credit balance of the account.
    pub credit_balance_used_cents: i64,
    pub average_daily_balance_cents: i64,
    pub interest_cents: i64,
    pub closing_balance_cents: i64,
}

/// Output from [`evaluate_revolving_cycle`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevolvingCycleReport {
    pub cycle_start_date: String,
    pub cycle_end_date: String,
    pub cycle_days: u32,
    pub balance_method: RevolvingBalanceMethod,
    pub grace_period_satisfied: bool,
    pub trailing_interest_active: bool,
    pub opening_total_cents: i64,
    pub total_charges_cents: i64,
    pub total_fees_cents: i64,
    pub total_credits_cents: i64,
    /// Everything paid in this cycle, also what was paid above the balance.
    pub total_payments_cents: i64,
    pub minimum_payment_allocated_cents: i64,
    pub excess_payment_allocated_cents: i64,
    pub total_interest_cents: i64,
    pub closing_total_cents: i64,
    /// What the lender owes the cardholder at the end: money paid or credited above the balance (12 CFR 1026.11).
    /// It is `openingCreditBalanceCents` of the next cycle.
    pub credit_balance_cents: i64,
    pub new_minimum_payment_due_cents: i64,
    pub late_fee_triggered: bool,
    pub over_limit: bool,
    pub buckets: Vec<RevolvingBucketResult>,
}

struct BucketState {
    id: String,
    kind: RevolvingBucketKind,
    rate_m: i64,
    rate_bps: i64,
    grace_eligible: bool,
    opening: i64,
    balance: i64,
    charges: i64,
    fees: i64,
    credits: i64,
    pay_min: i64,
    pay_excess: i64,
    credit_used: i64,
    sum_daily_bal: i128,
    daily_interest_acc: i128,
}

fn default_grace_eligible(kind: RevolvingBucketKind) -> bool {
    kind == RevolvingBucketKind::Purchase
}

/// Evaluate one revolving credit / credit-card billing cycle with CARD Act § 1666c allocation.
pub fn evaluate_revolving_cycle(input: &RevolvingCycleInput) -> Result<RevolvingCycleReport, String> {
    let start = Ymd::parse(&input.cycle_start_date)
        .ok_or_else(|| format!("Invalid cycleStartDate: {}", input.cycle_start_date))?;
    let end = Ymd::parse(&input.cycle_end_date)
        .ok_or_else(|| format!("Invalid cycleEndDate: {}", input.cycle_end_date))?;
    if end < start {
        return Err("cycleEndDate must not precede cycleStartDate".into());
    }
    let cycle_days_i64 = start.days_between(end) + 1;
    if !(1..=366).contains(&cycle_days_i64) {
        return Err("Cycle length must be 1..=366 days".into());
    }
    let cycle_days = cycle_days_i64 as u32;
    let year_basis = input.year_basis_days.unwrap_or(365);
    if !(360..=366).contains(&year_basis) {
        return Err("yearBasisDays must be 360..=366".into());
    }
    if input.buckets.is_empty() || input.buckets.len() > 32 {
        return Err("buckets must contain 1..=32 APR buckets".into());
    }
    if input.prior_statement_balance_cents < 0 || input.prior_min_payment_due_cents < 0 {
        return Err("prior statement amounts must be non-negative".into());
    }
    if !(0..=MAX_MONETARY_CENTS).contains(&input.opening_credit_balance_cents) {
        return Err(format!("openingCreditBalanceCents must be 0..={}", MAX_MONETARY_CENTS));
    }

    let mut states: Vec<BucketState> = Vec::with_capacity(input.buckets.len());
    for b in &input.buckets {
        if b.id.trim().is_empty() {
            return Err("bucket id must not be empty".into());
        }
        if states.iter().any(|s| s.id == b.id) {
            return Err(format!("Duplicate bucket id '{}'", b.id));
        }
        if !(0..=MAX_MONETARY_CENTS).contains(&b.opening_balance_cents) {
            return Err(format!("openingBalanceCents must be 0..={}", MAX_MONETARY_CENTS));
        }
        let rate_m = resolve_rate_millionths(b.annual_rate_bps, b.annual_rate_pct)?;
        let rate_bps = i128_to_i64_checked(
            round_rational(rate_m as i128, 100, RoundingMode::RoundHalfUp),
            "bucketRateBps",
        )?;
        states.push(BucketState {
            id: b.id.clone(),
            kind: b.kind,
            rate_m,
            rate_bps,
            grace_eligible: b.grace_eligible.unwrap_or_else(|| default_grace_eligible(b.kind)),
            opening: b.opening_balance_cents,
            balance: b.opening_balance_cents,
            charges: 0,
            fees: 0,
            credits: 0,
            pay_min: 0,
            pay_excess: 0,
            credit_used: 0,
            sum_daily_bal: 0,
            daily_interest_acc: 0,
        });
    }

    // Parse & validate transactions, grouping by day offset within cycle.
    let mut tx_by_day: Vec<Vec<&RevolvingTransaction>> = vec![Vec::new(); cycle_days as usize];
    let mut total_payments_all = 0i64;
    let mut total_credits = 0i64;
    for tx in &input.transactions {
        let d = Ymd::parse(&tx.date)
            .ok_or_else(|| format!("Invalid transaction date: {}", tx.date))?;
        if d < start || d > end {
            return Err(format!(
                "Transaction date {} outside cycle [{}, {}]",
                d, start, end
            ));
        }
        if !(1..=MAX_MONETARY_CENTS).contains(&tx.amount_cents) {
            return Err(format!("Transaction amountCents must be 1..={}", MAX_MONETARY_CENTS));
        }
        if tx.kind == RevolvingTxKind::Payment {
            total_payments_all =
                checked_add_i64(total_payments_all, tx.amount_cents, "totalPaymentsCents")?;
        } else {
            let bid = tx
                .bucket_id
                .as_deref()
                .ok_or_else(|| "bucketId is required for CHARGE, FEE, and CREDIT transactions".to_string())?;
            if !states.iter().any(|s| s.id == bid) {
                return Err(format!("Unknown bucketId '{}'", bid));
            }
            if tx.kind == RevolvingTxKind::Credit {
                total_credits = checked_add_i64(total_credits, tx.amount_cents, "totalCreditsCents")?;
            }
        }
        let off = start.days_between(d) as usize;
        tx_by_day[off].push(tx);
    }

    // Precompute ascending (lowest-APR first for min payment) and descending (highest-APR first for CARD Act excess)
    // index orders with deterministic `id` tie-break so input bucket ordering never alters results (#354).
    let mut asc_order: Vec<usize> = (0..states.len()).collect();
    asc_order.sort_by(|&a, &b| states[a].rate_m.cmp(&states[b].rate_m).then_with(|| states[a].id.cmp(&states[b].id)));
    let mut desc_order: Vec<usize> = (0..states.len()).collect();
    desc_order.sort_by(|&a, &b| states[b].rate_m.cmp(&states[a].rate_m).then_with(|| states[a].id.cmp(&states[b].id)));

    let mut min_remaining = input.prior_min_payment_due_cents;
    let mut total_min_alloc = 0i64;
    let mut total_excess_alloc = 0i64;
    // Money of the cardholder that nothing is owed for yet. It pays the next charge, fee or interest.
    let mut credit_balance = input.opening_credit_balance_cents;

    for day_txs in &tx_by_day {
        // Apply charges, fees, credits first.
        for tx in day_txs {
            if tx.kind == RevolvingTxKind::Payment {
                continue;
            }
            let bid = tx.bucket_id.as_deref().unwrap_or("");
            let s = states.iter_mut().find(|s| s.id == bid).unwrap();
            match tx.kind {
                RevolvingTxKind::Charge => {
                    s.charges = checked_add_i64(s.charges, tx.amount_cents, "bucketCharges")?;
                    s.balance = checked_add_i64(s.balance, tx.amount_cents, "bucketBalance")?;
                }
                RevolvingTxKind::Fee => {
                    s.fees = checked_add_i64(s.fees, tx.amount_cents, "bucketFees")?;
                    s.balance = checked_add_i64(s.balance, tx.amount_cents, "bucketBalance")?;
                }
                RevolvingTxKind::Credit => {
                    let used = tx.amount_cents.min(s.balance);
                    s.credits = checked_add_i64(s.credits, used, "bucketCredits")?;
                    s.balance -= used;
                    credit_balance = checked_add_i64(credit_balance, tx.amount_cents - used, "creditBalanceCents")?;
                }
                RevolvingTxKind::Payment => unreachable!(),
            }
        }
        for &idx in &desc_order {
            let used = credit_balance.min(states[idx].balance);
            states[idx].balance -= used;
            states[idx].credit_used = checked_add_i64(states[idx].credit_used, used, "creditBalanceUsedCents")?;
            credit_balance -= used;
        }

        // Apply payments: minimum payment to lowest-APR first; CARD Act excess strictly to highest-APR first.
        for tx in day_txs {
            if tx.kind != RevolvingTxKind::Payment {
                continue;
            }
            let mut rem = tx.amount_cents;
            let orig_to_min = rem.min(min_remaining);
            let mut to_min = orig_to_min;
            min_remaining -= orig_to_min;
            if to_min > 0 {
                for &idx in &asc_order {
                    if to_min == 0 {
                        break;
                    }
                    let take = to_min.min(states[idx].balance);
                    if take > 0 {
                        states[idx].balance -= take;
                        states[idx].pay_min =
                            checked_add_i64(states[idx].pay_min, take, "bucketPayMin")?;
                        total_min_alloc =
                            checked_add_i64(total_min_alloc, take, "minPaymentAllocated")?;
                        to_min -= take;
                        rem -= take;
                    }
                }
            }
            if rem > 0 {
                for &idx in &desc_order {
                    if rem == 0 {
                        break;
                    }
                    let take = rem.min(states[idx].balance);
                    if take > 0 {
                        states[idx].balance -= take;
                        states[idx].pay_excess =
                            checked_add_i64(states[idx].pay_excess, take, "bucketPayExcess")?;
                        total_excess_alloc =
                            checked_add_i64(total_excess_alloc, take, "excessPaymentAllocated")?;
                        rem -= take;
                    }
                }
                credit_balance = checked_add_i64(credit_balance, rem, "creditBalanceCents")?;
            }
        }

        // Accumulate end-of-day balances for ADB / Daily Balance methods.
        for s in &mut states {
            s.sum_daily_bal += s.balance as i128;
            if input.balance_method == RevolvingBalanceMethod::DailyBalance {
                let d_int = round_rational(
                    (s.balance as i128) * (s.rate_m as i128),
                    RATE_MILLIONTHS_DENOM * (year_basis as i128),
                    input.rounding_mode,
                );
                s.daily_interest_acc += d_int;
            }
        }
    }

    let grace_satisfied = input.prior_statement_paid_in_full
        && total_payments_all >= input.prior_statement_balance_cents;
    let trailing_interest_active = !input.prior_statement_paid_in_full;

    let mut opening_total = 0i64;
    let mut total_charges = 0i64;
    let mut total_fees = 0i64;
    let mut total_interest = 0i64;
    let mut closing_total = 0i64;
    let mut adbs = vec![0i64; states.len()];
    let mut interests = vec![0i64; states.len()];
    let mut grace_applied_flags = vec![false; states.len()];
    let mut closing_credit_used = vec![0i64; states.len()];
    let mut closings = vec![0i64; states.len()];

    for (idx, s) in states.iter().enumerate() {
        let grace_applied = s.grace_eligible && grace_satisfied;
        grace_applied_flags[idx] = grace_applied;
        adbs[idx] = i128_to_i64_checked(
            round_rational(s.sum_daily_bal, cycle_days as i128, input.rounding_mode),
            "averageDailyBalanceCents",
        )?;
        interests[idx] = if grace_applied || s.rate_m == 0 {
            0
        } else {
            match input.balance_method {
                RevolvingBalanceMethod::AverageDailyBalance => i128_to_i64_checked(
                    round_rational(
                        s.sum_daily_bal * (s.rate_m as i128),
                        RATE_MILLIONTHS_DENOM * (year_basis as i128),
                        input.rounding_mode,
                    ),
                    "bucketInterestCents",
                )?,
                RevolvingBalanceMethod::DailyBalance => {
                    i128_to_i64_checked(s.daily_interest_acc, "bucketInterestCents")?
                }
                RevolvingBalanceMethod::AdjustedBalance => {
                    let adj_bal = (s.opening - s.pay_min - s.pay_excess - s.credits - s.credit_used).max(0) as i128;
                    i128_to_i64_checked(
                        round_rational(
                            adj_bal * (s.rate_m as i128) * (cycle_days as i128),
                            RATE_MILLIONTHS_DENOM * (year_basis as i128),
                            input.rounding_mode,
                        ),
                        "bucketInterestCents",
                    )?
                }
                RevolvingBalanceMethod::PreviousBalance => i128_to_i64_checked(
                    round_rational(
                        (s.opening as i128) * (s.rate_m as i128) * (cycle_days as i128),
                        RATE_MILLIONTHS_DENOM * (year_basis as i128),
                        input.rounding_mode,
                    ),
                    "bucketInterestCents",
                )?,
            }
        };
        closings[idx] = checked_add_i64(s.balance, interests[idx], "bucketClosingCents")?;
    }

    // Apply residual closing credit balance in highest-APR order (deterministic `id` tie-break)
    // so next-statement interest never depends on input bucket ordering (#354, QA law 11).
    for &idx in &desc_order {
        let used = credit_balance.min(closings[idx]);
        credit_balance -= used;
        closings[idx] -= used;
        closing_credit_used[idx] = used;
    }

    let mut buckets_out = Vec::with_capacity(states.len());
    for (idx, s) in states.into_iter().enumerate() {
        let interest = interests[idx];
        let closing = closings[idx];
        let total_pay = checked_add_i64(s.pay_min, s.pay_excess, "bucketTotalPayments")?;

        opening_total = checked_add_i64(opening_total, s.opening, "openingTotalCents")?;
        total_charges = checked_add_i64(total_charges, s.charges, "totalChargesCents")?;
        total_fees = checked_add_i64(total_fees, s.fees, "totalFeesCents")?;
        total_interest = checked_add_i64(total_interest, interest, "totalInterestCents")?;
        closing_total = checked_add_i64(closing_total, closing, "closingTotalCents")?;

        buckets_out.push(RevolvingBucketResult {
            id: s.id,
            kind: s.kind,
            annual_rate_bps: s.rate_bps,
            grace_eligible: s.grace_eligible,
            grace_applied: grace_applied_flags[idx],
            opening_balance_cents: s.opening,
            charges_cents: s.charges,
            fees_cents: s.fees,
            credits_cents: s.credits,
            payments_minimum_cents: s.pay_min,
            payments_excess_cents: s.pay_excess,
            total_payments_cents: total_pay,
            credit_balance_used_cents: s.credit_used + closing_credit_used[idx],
            average_daily_balance_cents: adbs[idx],
            interest_cents: interest,
            closing_balance_cents: closing,
        });
    }

    let min_floor = input.min_payment_floor_cents.unwrap_or(2_500).max(0);
    let min_pct = input.min_payment_pct_bps.unwrap_or(200).clamp(0, 10_000);
    let pct_amt = i128_to_i64_checked(
        round_rational(
            (closing_total as i128) * (min_pct as i128),
            10_000,
            input.rounding_mode,
        ),
        "newMinimumPaymentDueCents",
    )?;
    let new_min = if closing_total == 0 {
        0
    } else {
        closing_total.min(min_floor.max(pct_amt))
    };
    let late_fee_triggered =
        input.prior_min_payment_due_cents > 0 && total_payments_all < input.prior_min_payment_due_cents;
    let over_limit = input
        .credit_limit_cents
        .is_some_and(|lim| closing_total > lim);

    Ok(RevolvingCycleReport {
        cycle_start_date: input.cycle_start_date.clone(),
        cycle_end_date: input.cycle_end_date.clone(),
        cycle_days,
        balance_method: input.balance_method,
        grace_period_satisfied: grace_satisfied,
        trailing_interest_active,
        opening_total_cents: opening_total,
        total_charges_cents: total_charges,
        total_fees_cents: total_fees,
        total_credits_cents: total_credits,
        total_payments_cents: total_payments_all,
        minimum_payment_allocated_cents: total_min_alloc,
        excess_payment_allocated_cents: total_excess_alloc,
        total_interest_cents: total_interest,
        closing_total_cents: closing_total,
        credit_balance_cents: credit_balance,
        new_minimum_payment_due_cents: new_min,
        late_fee_triggered,
        over_limit,
        buckets: buckets_out,
    })
}

// ============================================================================
// 2. HELOC Draw → Repayment Schedule
// ============================================================================

/// A draw event during the HELOC draw period (1-indexed period).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HelocDraw {
    pub period: u32,
    pub amount_cents: i64,
}

/// A variable-rate reset effective on a given HELOC period (1-indexed).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HelocRateReset {
    pub effective_period: u32,
    #[serde(default = "crate::calendar::rate_not_given", skip_serializing_if = "crate::calendar::is_rate_not_given")]
    pub annual_rate_bps: i64,
    #[serde(default)]
    pub annual_rate_pct: Option<f64>,
}

/// Input for [`evaluate_heloc_schedule`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HelocScheduleInput {
    pub start_date: String,
    pub credit_limit_cents: i64,
    #[serde(default)]
    pub opening_balance_cents: i64,
    pub draw_months: u32,
    pub repayment_months: u32,
    #[serde(default = "crate::calendar::rate_not_given", skip_serializing_if = "crate::calendar::is_rate_not_given")]
    pub annual_rate_bps: i64,
    #[serde(default)]
    pub annual_rate_pct: Option<f64>,
    /// Optional minimum principal percent during draw period (e.g., `100` = 1% of balance; omitted = interest-only).
    #[serde(default)]
    pub draw_min_pct_bps: Option<i64>,
    #[serde(default)]
    pub draws: Vec<HelocDraw>,
    #[serde(default)]
    pub rate_resets: Vec<HelocRateReset>,
    #[serde(default)]
    pub rounding_mode: RoundingMode,
}

/// One monthly row in [`HelocScheduleReport`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelocPeriodRow {
    pub period: u32,
    pub due_date: String,
    pub phase: String,
    pub annual_rate_bps: i64,
    pub opening_balance_cents: i64,
    pub draw_cents: i64,
    pub interest_cents: i64,
    pub principal_cents: i64,
    pub payment_cents: i64,
    pub closing_balance_cents: i64,
}

/// Output from [`evaluate_heloc_schedule`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelocScheduleReport {
    pub credit_limit_cents: i64,
    pub draw_months: u32,
    pub repayment_months: u32,
    pub peak_balance_cents: i64,
    pub balance_at_repayment_start_cents: i64,
    pub total_draws_cents: i64,
    pub total_interest_cents: i64,
    pub total_payment_cents: i64,
    pub periods: Vec<HelocPeriodRow>,
}

/// Evaluate a HELOC schedule from draw period (IO or % of balance) through full repayment amortization.
pub fn evaluate_heloc_schedule(input: &HelocScheduleInput) -> Result<HelocScheduleReport, String> {
    let start = Ymd::parse(&input.start_date)
        .ok_or_else(|| format!("Invalid startDate: {}", input.start_date))?;
    if !(1..=MAX_MONETARY_CENTS).contains(&input.credit_limit_cents) {
        return Err(format!("creditLimitCents must be 1..={}", MAX_MONETARY_CENTS));
    }
    if input.opening_balance_cents < 0 || input.opening_balance_cents > input.credit_limit_cents {
        return Err("openingBalanceCents must be 0..=creditLimitCents".into());
    }
    let total_months = input
        .draw_months
        .checked_add(input.repayment_months)
        .ok_or_else(|| "drawMonths + repaymentMonths overflowed".to_string())?;
    if !(1..=480).contains(&total_months) {
        return Err("drawMonths + repaymentMonths must be 1..=480".into());
    }
    if let Some(bps) = input.draw_min_pct_bps {
        if !(0..=10_000).contains(&bps) {
            return Err("drawMinPctBps must be 0..=10000".into());
        }
    }

    for d in &input.draws {
        if d.period == 0 || d.period > input.draw_months {
            return Err(format!(
                "HELOC draw period {} must be within draw period 1..={}",
                d.period, input.draw_months
            ));
        }
        if !(1..=MAX_MONETARY_CENTS).contains(&d.amount_cents) {
            return Err(format!("HELOC draw amountCents must be 1..={}", MAX_MONETARY_CENTS));
        }
    }

    let mut cur_rate_m = resolve_rate_millionths(input.annual_rate_bps, input.annual_rate_pct)?;
    let mut resets: Vec<(u32, i64)> = Vec::with_capacity(input.rate_resets.len());
    for rr in &input.rate_resets {
        let rm = resolve_rate_millionths(rr.annual_rate_bps, rr.annual_rate_pct)?;
        resets.push((rr.effective_period, rm));
    }
    resets.sort_by_key(|&(p, _)| p);

    let mut bal = input.opening_balance_cents;
    let mut peak_bal = bal;
    let mut bal_at_repay = bal;
    let mut total_draws = 0i64;
    let mut total_int = 0i64;
    let mut total_pmt = 0i64;
    let mut repay_pmt = 0i64;
    let mut periods = Vec::with_capacity(total_months as usize);

    for p in 1..=total_months {
        let due_date = start.add_months(p as i32, Some(start.day)).to_iso();
        let mut rate_changed = false;
        for &(ep, rm) in &resets {
            if ep == p {
                cur_rate_m = rm;
                rate_changed = true;
            }
        }
        let cur_rate_bps = i128_to_i64_checked(
            round_rational(cur_rate_m as i128, 100, RoundingMode::RoundHalfUp),
            "helocRateBps",
        )?;

        let opening = bal;
        let is_draw = p <= input.draw_months;
        let phase = if is_draw { "DRAW" } else { "REPAYMENT" };
        let draw_amt: i64 = input
            .draws
            .iter()
            .filter(|d| d.period == p)
            .try_fold(0i64, |acc, d| checked_add_i64(acc, d.amount_cents, "helocDraw"))?;
        let after_draw = checked_add_i64(opening, draw_amt, "helocBalanceAfterDraw")?;
        if after_draw > input.credit_limit_cents {
            return Err(format!(
                "HELOC balance {} exceeds creditLimitCents {} at period {}",
                after_draw, input.credit_limit_cents, p
            ));
        }
        if after_draw > peak_bal {
            peak_bal = after_draw;
        }
        if p == input.draw_months + 1 {
            bal_at_repay = after_draw;
        }

        let interest = i128_to_i64_checked(
            round_rational(
                (after_draw as i128) * (cur_rate_m as i128),
                RATE_MILLIONTHS_DENOM * 12,
                input.rounding_mode,
            ),
            "helocInterestCents",
        )?;

        let (payment, prin, closing) = if is_draw {
            let min_pay = match input.draw_min_pct_bps {
                Some(bps) if bps > 0 => {
                    let pct_p = i128_to_i64_checked(
                        round_rational(
                            (after_draw as i128) * (bps as i128),
                            10_000,
                            input.rounding_mode,
                        ),
                        "helocDrawMinPay",
                    )?;
                    pct_p.max(interest)
                }
                _ => interest,
            };
            let max_pay = checked_add_i64(after_draw, interest, "helocMaxPay")?;
            let pay = min_pay.min(max_pay);
            let pr = (pay - interest).max(0);
            (pay, pr, after_draw - pr)
        } else {
            let rem = total_months - p + 1;
            if p == input.draw_months + 1 || rate_changed {
                repay_pmt = try_level_payment_cents_millionths(after_draw, cur_rate_m, rem)?;
            }
            if p == total_months {
                let pay = checked_add_i64(after_draw, interest, "helocFinalPay")?;
                (pay, after_draw, 0)
            } else {
                let pr = (repay_pmt - interest).clamp(0, after_draw);
                let pay = checked_add_i64(interest, pr, "helocRepayPayment")?;
                (pay, pr, after_draw - pr)
            }
        };

        bal = closing;
        total_draws = checked_add_i64(total_draws, draw_amt, "helocTotalDraws")?;
        total_int = checked_add_i64(total_int, interest, "helocTotalInterest")?;
        total_pmt = checked_add_i64(total_pmt, payment, "helocTotalPayment")?;

        periods.push(HelocPeriodRow {
            period: p,
            due_date,
            phase: phase.into(),
            annual_rate_bps: cur_rate_bps,
            opening_balance_cents: opening,
            draw_cents: draw_amt,
            interest_cents: interest,
            principal_cents: prin,
            payment_cents: payment,
            closing_balance_cents: closing,
        });
    }

    Ok(HelocScheduleReport {
        credit_limit_cents: input.credit_limit_cents,
        draw_months: input.draw_months,
        repayment_months: input.repayment_months,
        peak_balance_cents: peak_bal,
        balance_at_repayment_start_cents: bal_at_repay,
        total_draws_cents: total_draws,
        total_interest_cents: total_int,
        total_payment_cents: total_pmt,
        periods,
    })
}

// ============================================================================
// 3. Revolving Account Certification
// ============================================================================

/// One invariant check inside [`RevolvingCertificationReport`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevolvingInvariantCheck {
    pub id: String,
    pub passed: bool,
    pub detail: String,
}

/// Input for [`certify_revolving_account`]. Supply at least one section.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RevolvingCertificationInput {
    #[serde(default)]
    pub cycle: Option<RevolvingCycleInput>,
    #[serde(default)]
    pub heloc: Option<HelocScheduleInput>,
}

/// Output from [`certify_revolving_account`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevolvingCertificationReport {
    pub status: String,
    pub all_invariants_proved: bool,
    pub invariants: Vec<RevolvingInvariantCheck>,
}

/// Return `(bucket_id, excess_cents, credits_direct_cents, credit_used_in_cycle_cents)` per bucket
/// from an independent chronological replay of the cycle.
/// Uses `i128` throughout so `-C overflow-checks=off` cannot wrap on boundary inputs.
fn excess_by_card_act(cyc: &RevolvingCycleInput) -> Vec<(&str, i128, i128, i128)> {
    struct Row<'a> {
        id: &'a str,
        rate_m: i64,
        owed: i128,
        excess: i128,
        credits_direct: i128,
        credit_used: i128,
    }
    let mut rows: Vec<Row<'_>> = cyc
        .buckets
        .iter()
        .map(|b| Row {
            id: &b.id,
            rate_m: resolve_rate_millionths(b.annual_rate_bps, b.annual_rate_pct).unwrap_or(0),
            owed: b.opening_balance_cents as i128,
            excess: 0,
            credits_direct: 0,
            credit_used: 0,
        })
        .collect();
    rows.sort_by(|a, b| b.rate_m.cmp(&a.rate_m).then_with(|| a.id.cmp(b.id)));
    let (mut min_left, mut credit) = (
        cyc.prior_min_payment_due_cents as i128,
        cyc.opening_credit_balance_cents as i128,
    );
    let mut days: Vec<&str> = cyc.transactions.iter().map(|t| t.date.as_str()).collect();
    days.extend([cyc.cycle_start_date.as_str()]);
    days.sort_unstable();
    days.dedup();
    // Pays from `cash` in the order of `rows` and returns what is left of it.
    fn pay<'a, 'b: 'a>(
        rows: impl Iterator<Item = &'a mut Row<'b>>,
        mut cash: i128,
        is_excess: bool,
        is_credit_used: bool,
    ) -> i128 {
        for r in rows {
            let part = cash.min(r.owed);
            r.owed -= part;
            if is_excess {
                r.excess += part;
            }
            if is_credit_used {
                r.credit_used += part;
            }
            cash -= part;
        }
        cash
    }
    for day in days {
        let today = || cyc.transactions.iter().filter(move |t| t.date == day);
        for t in today().filter(|t| t.kind != RevolvingTxKind::Payment) {
            let Some(r) = rows.iter_mut().find(|r| Some(r.id) == t.bucket_id.as_deref()) else { continue };
            let amt = t.amount_cents as i128;
            if t.kind == RevolvingTxKind::Credit {
                let used = amt.min(r.owed);
                r.owed -= used;
                r.credits_direct += used;
                credit += amt - used;
            } else {
                r.owed += amt;
            }
        }
        credit = pay(rows.iter_mut(), credit, false, true);
        for t in today().filter(|t| t.kind == RevolvingTxKind::Payment) {
            // The minimum goes to the lowest rate first; among equal rates to the first one of the input.
            let amt = t.amount_cents as i128;
            let to_min = amt.min(min_left);
            let mut lowest_first: Vec<&mut Row<'_>> = rows.iter_mut().collect();
            lowest_first.sort_by(|a, b| a.rate_m.cmp(&b.rate_m).then_with(|| a.id.cmp(b.id)));
            let not_used = pay(lowest_first.into_iter(), to_min, false, false);
            min_left -= to_min;
            credit += pay(rows.iter_mut(), amt - to_min + not_used, true, false);
        }
    }
    rows.into_iter()
        .map(|r| (r.id, r.excess, r.credits_direct, r.credit_used))
        .collect()
}

/// Independently verify bucket conservation, CARD Act excess allocation, and HELOC bounds.
pub fn certify_revolving_account(
    input: &RevolvingCertificationInput,
) -> Result<RevolvingCertificationReport, String> {
    if input.cycle.is_none() && input.heloc.is_none() {
        return Err("Provide at least one revolving section (cycle or heloc)".into());
    }

    let mut invariants = Vec::new();

    if let Some(ref cyc) = input.cycle {
        let rep = evaluate_revolving_cycle(cyc)?;
        let replay_rows = excess_by_card_act(cyc);
        let year_basis = cyc.year_basis_days.unwrap_or(365) as i128;
        let cycle_days = rep.cycle_days as i128;
        let int_ok = rep.buckets.iter().all(|b| {
            let Some(bi) = cyc.buckets.iter().find(|cb| cb.id == b.id) else { return false };
            let Some(&(_, _, credits_direct, credit_used_in_cycle)) = replay_rows.iter().find(|r| r.0 == b.id) else { return false };
            let rate_m = match resolve_rate_millionths(bi.annual_rate_bps, bi.annual_rate_pct) {
                Ok(v) => v as i128,
                Err(_) => return false,
            };
            if b.grace_applied || rate_m == 0 {
                return b.interest_cents == 0;
            }
            match cyc.balance_method {
                RevolvingBalanceMethod::AdjustedBalance => {
                    let adj_bal = (b.opening_balance_cents as i128
                        - b.total_payments_cents as i128
                        - credits_direct
                        - credit_used_in_cycle)
                        .max(0);
                    let exp_i = round_rational(
                        adj_bal * rate_m * cycle_days,
                        RATE_MILLIONTHS_DENOM * year_basis,
                        cyc.rounding_mode,
                    );
                    b.interest_cents as i128 == exp_i
                }
                RevolvingBalanceMethod::PreviousBalance => {
                    let exp_i = round_rational(
                        (b.opening_balance_cents as i128) * rate_m * cycle_days,
                        RATE_MILLIONTHS_DENOM * year_basis,
                        cyc.rounding_mode,
                    );
                    b.interest_cents as i128 == exp_i
                }
                _ => true,
            }
        });
        let bucket_ok = rep.buckets.iter().all(|b| {
            let expected_close = (b.opening_balance_cents as i128)
                + (b.charges_cents as i128)
                + (b.fees_cents as i128)
                + (b.interest_cents as i128)
                - (b.credits_cents as i128)
                - (b.total_payments_cents as i128)
                - (b.credit_balance_used_cents as i128);
            expected_close == (b.closing_balance_cents as i128) && b.closing_balance_cents >= 0
        });
        let sum_close: i128 = rep.buckets.iter().map(|b| b.closing_balance_cents as i128).sum();
        let sum_ok = sum_close == (rep.closing_total_cents as i128);
        // Every cent in or out of the account: what was paid above the balance is owed to the cardholder, not gone.
        let given = |kind: RevolvingTxKind| -> i128 {
            cyc.transactions
                .iter()
                .filter(|t| t.kind == kind)
                .map(|t| t.amount_cents as i128)
                .sum()
        };
        let account_ok = (rep.opening_total_cents as i128) - (cyc.opening_credit_balance_cents as i128)
            + given(RevolvingTxKind::Charge)
            + given(RevolvingTxKind::Fee)
            + (rep.total_interest_cents as i128)
            - given(RevolvingTxKind::Credit)
            - given(RevolvingTxKind::Payment)
            == (rep.closing_total_cents as i128) - (rep.credit_balance_cents as i128)
            && (rep.closing_total_cents == 0 || rep.credit_balance_cents == 0);
        invariants.push(RevolvingInvariantCheck {
            id: "INV_REVOLVING_BUCKET_CONSERVATION".into(),
            passed: bucket_ok && sum_ok && account_ok && int_ok,
            detail: format!("bucket_ok={bucket_ok}, sum_ok={sum_ok}, account_ok={account_ok}, int_ok={int_ok}"),
        });

        // CARD Act § 1666c: on the day of a payment, what is above the minimum goes to a bucket only when every bucket with a
        // higher rate is at zero. The balances of that day count, not those at the end: a charge may come after the payment.
        // Also enforce QA law 11: reversing bucket input order yields identical per-bucket results (#354).
        let card_act_ok = replay_rows
            .iter()
            .all(|(id, cents, _, _)| rep.buckets.iter().any(|b| b.id == *id && (b.payments_excess_cents as i128) == *cents));
        let permutation_ok = if cyc.buckets.len() > 1 {
            let mut rev = cyc.clone();
            rev.buckets.reverse();
            evaluate_revolving_cycle(&rev).is_ok_and(|rev_rep| {
                rep.buckets.iter().all(|b| {
                    rev_rep.buckets.iter().find(|rb| rb.id == b.id).is_some_and(|rb| {
                        rb.closing_balance_cents == b.closing_balance_cents
                            && rb.interest_cents == b.interest_cents
                            && rb.total_payments_cents == b.total_payments_cents
                            && rb.credit_balance_used_cents == b.credit_balance_used_cents
                    })
                })
            })
        } else {
            true
        };
        invariants.push(RevolvingInvariantCheck {
            id: "INV_CARD_ACT_EXCESS_ALLOCATION".into(),
            passed: card_act_ok && permutation_ok,
            detail: format!("excess_allocated={}c, card_act_ok={card_act_ok}, permutation_ok={permutation_ok}", rep.excess_payment_allocated_cents),
        });
    }

    if let Some(ref heloc) = input.heloc {
        let rep = evaluate_heloc_schedule(heloc)?;
        let within_limit = rep.peak_balance_cents <= rep.credit_limit_cents;
        let roll_ok = rep.periods.iter().all(|r| {
            r.opening_balance_cents + r.draw_cents + r.interest_cents - r.payment_cents
                == r.closing_balance_cents
        });
        let end_zero = rep.periods.last().is_some_and(|r| r.closing_balance_cents == 0);
        let passed = within_limit && roll_ok && end_zero;
        invariants.push(RevolvingInvariantCheck {
            id: "INV_HELOC_REPAYMENT_AMORTIZATION".into(),
            passed,
            detail: format!("within_limit={within_limit}, roll_ok={roll_ok}, end_zero={end_zero}"),
        });
    }

    let all_ok = invariants.iter().all(|c| c.passed);
    Ok(RevolvingCertificationReport {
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

    fn sample_cycle(paid_in_full: bool, payment_amt: i64) -> RevolvingCycleInput {
        RevolvingCycleInput {
            cycle_start_date: "2026-01-01".into(),
            cycle_end_date: "2026-01-30".into(), // 30 days
            balance_method: RevolvingBalanceMethod::AverageDailyBalance,
            year_basis_days: Some(365),
            credit_limit_cents: Some(500_000),
            prior_statement_balance_cents: 100_000,
            opening_credit_balance_cents: 0,
            prior_min_payment_due_cents: 5_000,
            prior_statement_paid_in_full: paid_in_full,
            min_payment_floor_cents: Some(2_500),
            min_payment_pct_bps: Some(200),
            rounding_mode: RoundingMode::RoundHalfUp,
            buckets: vec![
                RevolvingBucketInput {
                    id: "purch".into(),
                    kind: RevolvingBucketKind::Purchase,
                    opening_balance_cents: 100_000,
                    annual_rate_bps: 1_800, // 18%
                    annual_rate_pct: None,
                    grace_eligible: None,
                },
                RevolvingBucketInput {
                    id: "cash".into(),
                    kind: RevolvingBucketKind::CashAdvance,
                    opening_balance_cents: 50_000,
                    annual_rate_bps: 2_800, // 28%
                    annual_rate_pct: None,
                    grace_eligible: None,
                },
            ],
            transactions: vec![RevolvingTransaction {
                date: "2026-01-01".into(),
                kind: RevolvingTxKind::Payment,
                amount_cents: payment_amt,
                bucket_id: None,
            }],
        }
    }

    #[test]
    fn card_act_excess_allocation_and_grace_period() {
        // $500 payment: $50 min -> lowest APR (purch 18%); $450 excess -> highest APR (cash 28%).
        let rep = evaluate_revolving_cycle(&sample_cycle(false, 50_000)).unwrap();
        let purch = rep.buckets.iter().find(|b| b.id == "purch").unwrap();
        let cash = rep.buckets.iter().find(|b| b.id == "cash").unwrap();
        assert_eq!(purch.payments_minimum_cents, 5_000);
        assert_eq!(purch.payments_excess_cents, 0);
        assert_eq!(cash.payments_excess_cents, 45_000);
        assert!(rep.trailing_interest_active);
        assert!(purch.interest_cents > 0 && cash.interest_cents > 0);
        assert!(!rep.late_fee_triggered);

        // Paying full prior balance with grace suppresses purchase interest only (cash advance never has grace).
        let grace = evaluate_revolving_cycle(&sample_cycle(true, 100_000)).unwrap();
        let g_purch = grace.buckets.iter().find(|b| b.id == "purch").unwrap();
        let g_cash = grace.buckets.iter().find(|b| b.id == "cash").unwrap();
        assert!(grace.grace_period_satisfied);
        assert_eq!(g_purch.interest_cents, 0);
        assert_eq!(g_cash.interest_cents, 0); // paid off on day 1
    }

    #[test]
    fn heloc_draw_to_repayment_and_certification() {
        let heloc_in = HelocScheduleInput {
            start_date: "2026-01-01".into(),
            credit_limit_cents: 10_000_000, // $100k
            opening_balance_cents: 2_000_000,
            draw_months: 12,
            repayment_months: 60,
            annual_rate_bps: 800,
            annual_rate_pct: None,
            draw_min_pct_bps: None, // IO
            draws: vec![HelocDraw { period: 6, amount_cents: 3_000_000 }],
            rate_resets: vec![HelocRateReset {
                effective_period: 24,
                annual_rate_bps: 900,
                annual_rate_pct: None,
            }],
            rounding_mode: RoundingMode::RoundHalfUp,
        };
        let heloc = evaluate_heloc_schedule(&heloc_in).unwrap();
        assert_eq!(heloc.peak_balance_cents, 5_000_000);
        assert_eq!(heloc.balance_at_repayment_start_cents, 5_000_000);
        assert_eq!(heloc.periods.last().unwrap().closing_balance_cents, 0);

        let cert = certify_revolving_account(&RevolvingCertificationInput {
            cycle: Some(sample_cycle(false, 50_000)),
            heloc: Some(heloc_in),
        })
        .unwrap();
        assert_eq!(cert.status, "CERTIFIED");
        assert!(cert.all_invariants_proved);
        assert_eq!(cert.invariants.len(), 3);

        // Over-limit draw fails closed.
        let bad = HelocScheduleInput {
            start_date: "2026-01-01".into(),
            credit_limit_cents: 1_000_000,
            opening_balance_cents: 500_000,
            draw_months: 6,
            repayment_months: 12,
            annual_rate_bps: 800,
            annual_rate_pct: None,
            draw_min_pct_bps: None,
            draws: vec![HelocDraw { period: 1, amount_cents: 600_000 }],
            rate_resets: Vec::new(),
            rounding_mode: RoundingMode::RoundHalfUp,
        };
        assert!(evaluate_heloc_schedule(&bad).is_err());
    }
}
