//! Full Servicing calculation engine (pure deterministic Rust).
//! Implements amortization schedules, bill generation, deposit traces,
//! payment allocation strategies (FIFO / LIFO / CustomOrder / EqualDistribution),
//! dated fees, dated loan changes, mid-life onboarding, contract payment terms,
//! hand-checkable accrual stretch lines, daily payoff letter schedules, batch servicing,
//! and Regulation Z Appendix J TILA APR disclosures.

use crate::calendar::{
    calculate_payoff_quote, days_between_convention, resolve_rate_millionths,
    try_interest_cents_exact, year_fraction_with_anchor, DayCountConvention,
};
use crate::date::{days_in_month, days_in_year, Ymd};
use crate::dsi::{accrue_across_rates_exact, AccrualStretchLine};
use crate::fixed_monthly::level_payment_cents;
use crate::rounding::{round_rational, RoundingMode};
use crate::tila::{generate_tila_disclosure_dated, TilaDisclosure, TilaPaymentRow};
use crate::{checked_add_i64, checked_sub_i64, i128_to_i64_checked, MAX_MONETARY_CENTS};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BillingModel {
    #[default]
    Amortized,
    DailySimpleInterest,
    /// Monthly interest on the real unpaid principal balance ("flexible amortization", #44).
    /// On each due date, adds `round(unpaid_principal * annual_rate / 12)`. Paying a few days
    /// early or late changes nothing; missed bills and extra principal change later bills.
    MonthlyOnBalance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AllocationStrategy {
    #[default]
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

    pub fn periods_per_year_u32(self) -> u32 {
        match self {
            PaymentFrequency::Monthly => 12,
            PaymentFrequency::SemiMonthly => 24,
            PaymentFrequency::BiWeekly => 26,
            PaymentFrequency::Weekly => 52,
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

/// Horizontal (bill-by-bill) vs vertical (bucket-by-bucket across all due bills) waterfall scope (#36).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum WaterfallScope {
    #[default]
    PerBill,
    AllDueBills,
}

/// How an installment paid before its due date counts for interest accrual (#36).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EarlyInstallmentRule {
    #[default]
    OnReceipt,
    OnDueDate,
}

/// Per-deposit override for excess cash above open bills (#29).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DepositExcessPolicy {
    Principal,
    NextBills,
}

/// Category of a dated servicing fee (#33).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DatedFeeKind {
    #[default]
    Late,
    ReturnedPayment,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SkipInterestRule {
    #[default]
    NextPayments,
    NextBill,
    AtEnd,
    Waived,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RateChangePaymentRule {
    #[default]
    Recalculate,
    Keep,
    ReduceByInterestSaved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TermChangePaymentRule {
    #[default]
    Keep,
    Recalculate,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingDueDateOverride {
    pub period: u32,
    pub due_date: String,
    #[serde(default)]
    pub reason: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingRateOverride {
    pub effective_date: String,
    #[serde(default)]
    pub entered_date: Option<String>,
    #[serde(default)]
    pub annual_rate_bps: i64,
    /// Optional sub-basis-point rate (e.g., `11.375` = `11.375%`). Overrides `annualRateBps` when set.
    #[serde(default)]
    pub annual_rate_pct: Option<f64>,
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

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingBalanceMod {
    pub id: String,
    pub effective_date: String,
    #[serde(default)]
    pub entered_date: Option<String>,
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

/// Dated adjustment to accrued/unpaid interest (negative = credit, positive = debit, #41).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingInterestAdjustment {
    pub id: String,
    pub effective_date: String,
    #[serde(default)]
    pub entered_date: Option<String>,
    /// Signed adjustment in cents (negative lowers interest owed; positive raises interest owed).
    pub amount_cents: i64,
    #[serde(default)]
    pub reason: String,
}

/// Dated fee owed from `effectiveDate` until paid or `waivedDate` (#33).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingDatedFee {
    pub id: String,
    pub effective_date: String,
    #[serde(default)]
    pub entered_date: Option<String>,
    pub amount_cents: i64,
    #[serde(default)]
    pub kind: DatedFeeKind,
    #[serde(default)]
    pub waived_date: Option<String>,
    #[serde(default)]
    pub label: String,
}

/// Dated loan modification / lifecycle event (#34 & #40).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "SCREAMING_SNAKE_CASE", deny_unknown_fields)]
pub enum ServicingChange {
    #[serde(rename_all = "camelCase")]
    Skip {
        id: String,
        effective_date: String,
        #[serde(default)]
        entered_date: Option<String>,
        due_date: String,
        #[serde(default)]
        interest: SkipInterestRule,
        #[serde(default = "default_true")]
        extend_term: bool,
    },
    #[serde(rename_all = "camelCase")]
    DueDate {
        id: String,
        effective_date: String,
        #[serde(default)]
        entered_date: Option<String>,
        due_date: String,
        new_due_date: String,
    },
    #[serde(rename_all = "camelCase")]
    Payment {
        id: String,
        effective_date: String,
        #[serde(default)]
        entered_date: Option<String>,
        payment_cents: i64,
        first_due_date: String,
        #[serde(default)]
        last_due_date: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Rate {
        id: String,
        effective_date: String,
        #[serde(default)]
        entered_date: Option<String>,
        #[serde(default)]
        annual_rate_bps: i64,
        #[serde(default)]
        annual_rate_pct: Option<f64>,
        #[serde(default)]
        until: Option<String>,
        #[serde(default)]
        payment: RateChangePaymentRule,
    },
    #[serde(rename_all = "camelCase")]
    Term {
        id: String,
        effective_date: String,
        #[serde(default)]
        entered_date: Option<String>,
        add_payments: u32,
        #[serde(default)]
        payment: TermChangePaymentRule,
    },
    /// Stop interest accrual explicitly (e.g., charge-off, bankruptcy, hardship, #40).
    #[serde(rename_all = "camelCase")]
    AccrualSuspend {
        id: String,
        effective_date: String,
        #[serde(default)]
        entered_date: Option<String>,
        #[serde(default)]
        reason: String,
    },
    /// Resume interest accrual after an `ACCRUAL_SUSPEND` (#40).
    #[serde(rename_all = "camelCase")]
    AccrualResume {
        id: String,
        effective_date: String,
        #[serde(default)]
        entered_date: Option<String>,
        #[serde(default)]
        reason: String,
    },
    /// Forgive principal, interest, fees, or all remaining balance (settlement, separate from cash, #40).
    #[serde(rename_all = "camelCase")]
    Forgive {
        id: String,
        effective_date: String,
        #[serde(default)]
        entered_date: Option<String>,
        #[serde(default)]
        principal_cents: i64,
        #[serde(default)]
        interest_cents: i64,
        #[serde(default)]
        fees_cents: i64,
        #[serde(default)]
        forgive_remaining: bool,
        #[serde(default)]
        reason: String,
    },
    /// Bring a delinquent loan current by agreement, optionally moving missed bills to the end (#40).
    #[serde(rename_all = "camelCase")]
    ReAge {
        id: String,
        effective_date: String,
        #[serde(default)]
        entered_date: Option<String>,
        #[serde(default = "default_true")]
        move_missed_to_end: bool,
        #[serde(default)]
        reason: String,
    },
    /// Cancel the loan, reversing accrued interest and marking borrower cash returnable (#40).
    #[serde(rename_all = "camelCase")]
    Cancel {
        id: String,
        effective_date: String,
        #[serde(default)]
        entered_date: Option<String>,
        #[serde(default)]
        reason: String,
    },
}

/// Past-due bill carried in when onboarding a loan partway through (#35).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingOpeningUnpaidBill {
    pub due_date: String,
    pub remaining_cents: i64,
}

/// Mid-life onboarding state (and closing handoff snapshot emitted on every report, #35).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingOpeningState {
    pub as_of: String,
    pub principal_cents: i64,
    pub unpaid_interest_cents: i64,
    #[serde(default)]
    pub unpaid_fees_cents: i64,
    #[serde(default)]
    pub unpaid_bills: Vec<ServicingOpeningUnpaidBill>,
    pub next_due_date: String,
    pub payments_left: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingRefund {
    pub id: String,
    pub effective_date: String,
    #[serde(default)]
    pub entered_date: Option<String>,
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
    pub entered_date: Option<String>,
    #[serde(default)]
    pub clearing_date: Option<String>,
    /// Date on which a payment was returned (NSF/reversal). Reports strictly before this date include the payment (#40 / A3).
    #[serde(default)]
    pub returned_date: Option<String>,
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
    /// Optional per-payment bucket direction, e.g. `["PRINCIPAL"]` for principal-only or `["INTEREST","PRINCIPAL"]` (#36).
    #[serde(default)]
    pub apply_to: Vec<String>,
    /// Optional per-payment override for excess cash above open bills (`PRINCIPAL` or `NEXT_BILLS`, #29).
    #[serde(default)]
    pub excess_to: Option<DepositExcessPolicy>,
}

impl Default for ServicingDeposit {
    fn default() -> Self {
        Self {
            id: String::new(),
            effective_date: String::new(),
            entered_date: None,
            clearing_date: None,
            returned_date: None,
            amount_cents: 0,
            channel: String::new(),
            active: true,
            is_adhoc_refund: false,
            refunds: Vec::new(),
            note: String::new(),
            apply_to: Vec::new(),
            excess_to: None,
        }
    }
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
    /// Optional "as known on" cutoff date: events with `enteredDate > asKnownOnDate` are excluded (#40).
    #[serde(default)]
    pub as_known_on_date: Option<String>,
    pub principal_cents: i64,
    #[serde(default)]
    pub annual_rate_bps: i64,
    /// Optional sub-basis-point percentage rate (e.g., `11.375` = `11.375%`). Overrides `annualRateBps` when set (#40).
    #[serde(default)]
    pub annual_rate_pct: Option<f64>,
    pub term_months: u32,
    #[serde(default)]
    pub term_extension_months: u32,
    #[serde(default)]
    pub origination_fee_cents: i64,
    /// Optional signed contract payment amount in cents driving bills and disclosure (#24).
    #[serde(default)]
    pub contract_payment_cents: Option<i64>,
    pub billing_model: BillingModel,
    pub allocation_strategy: AllocationStrategy,
    pub convention: DayCountConvention,
    pub rounding_mode: RoundingMode,
    /// Priority order for CustomOrder strategy: e.g. ["FEES","INTEREST","PRINCIPAL"]
    #[serde(default)]
    pub custom_waterfall: Vec<String>,
    /// Apply waterfall per bill (`PER_BILL`, default) or across all due bills (`ALL_DUE_BILLS`, #36).
    #[serde(default)]
    pub waterfall_scope: WaterfallScope,
    /// Count early installments on receipt date (`ON_RECEIPT`, default) or on due date (`ON_DUE_DATE`, #36).
    #[serde(default)]
    pub early_installments: EarlyInstallmentRule,
    /// Optional small-balance write-off threshold at maturity in cents (e.g., `500` = $5.00, #36).
    #[serde(default)]
    pub small_balance_cents: i64,
    /// Whether unpaid fees make an installment past due (default `false` per FTC 16 CFR § 444.4, #32).
    #[serde(default)]
    pub fees_count_toward_delinquency: bool,
    #[serde(default)]
    pub rate_overrides: Vec<ServicingRateOverride>,
    #[serde(default)]
    pub payment_overrides: Vec<ServicingPaymentOverride>,
    #[serde(default)]
    pub balance_modifications: Vec<ServicingBalanceMod>,
    #[serde(default)]
    pub per_term_fees: Vec<ServicingFeeItem>,
    /// Dated fees owed starting on their `effectiveDate` (#33).
    #[serde(default)]
    pub fees: Vec<ServicingDatedFee>,
    /// Dated corrections to interest owed (negative = credit, positive = debit, #41).
    #[serde(default)]
    pub interest_adjustments: Vec<ServicingInterestAdjustment>,
    /// When true, a negative interest adjustment larger than unpaid interest reduces principal instead of carrying forward as interest credit (#41).
    #[serde(default)]
    pub interest_adjustment_credit_to_principal: bool,
    /// Dated loan modifications / lifecycle events (#34 & #40).
    #[serde(default)]
    pub changes: Vec<ServicingChange>,
    /// Optional mid-life onboarding balances & unpaid bills (#35).
    #[serde(default)]
    pub opening: Option<ServicingOpeningState>,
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
    /// For `MONTHLY_ON_BALANCE` (#44): days before a due date within which a regular payment
    /// pays that upcoming bill's full monthly interest (defaults to 15 days when omitted; set 0 to disable).
    #[serde(default)]
    pub early_payment_window_days: Option<u32>,
}

impl Default for ServicingLoanInput {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            description: String::new(),
            start_date: String::new(),
            snapshot_date: String::new(),
            as_known_on_date: None,
            principal_cents: 0,
            annual_rate_bps: 0,
            annual_rate_pct: None,
            term_months: 12,
            term_extension_months: 0,
            origination_fee_cents: 0,
            contract_payment_cents: None,
            billing_model: BillingModel::Amortized,
            allocation_strategy: AllocationStrategy::Fifo,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfEven,
            custom_waterfall: Vec::new(),
            waterfall_scope: WaterfallScope::PerBill,
            early_installments: EarlyInstallmentRule::OnReceipt,
            small_balance_cents: 0,
            fees_count_toward_delinquency: false,
            rate_overrides: Vec::new(),
            payment_overrides: Vec::new(),
            balance_modifications: Vec::new(),
            per_term_fees: Vec::new(),
            fees: Vec::new(),
            interest_adjustments: Vec::new(),
            interest_adjustment_credit_to_principal: false,
            changes: Vec::new(),
            opening: None,
            deposits: Vec::new(),
            payment_frequency: PaymentFrequency::Monthly,
            interest_only_periods: 0,
            balloon_payment_cents: None,
            rate_floor_bps: None,
            rate_cap_bps: None,
            skipped_periods: Vec::new(),
            due_date_overrides: Vec::new(),
            convert_excess_to_principal: false,
            pre_bill_days: 0,
            early_payment_window_days: None,
        }
    }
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
    /// IDs of any dated `changes` that modified this bill's due date or scheduled payment (#34).
    #[serde(default)]
    pub change_ids: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServicingInterestAdjustmentRecord {
    pub id: String,
    pub effective_date: String,
    pub amount_cents: i64,
    pub reason: String,
    pub applied_as_of_snapshot: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServicingFeeRecord {
    pub id: String,
    pub effective_date: String,
    pub amount_cents: i64,
    pub kind: DatedFeeKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waived_date: Option<String>,
    pub paid_cents: i64,
    pub remaining_unpaid_cents: i64,
    pub paid_by_deposit_ids: Vec<String>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paid_off_date: Option<String>,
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
    pub accrual_suspended: bool,
    pub is_canceled: bool,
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
    pub unpaid_fees_cents: i64,
    pub total_interest_adjustments_cents: i64,
    pub total_refunded_cents: i64,
    pub total_forgiven_cents: i64,
    pub written_off_small_balance_cents: i64,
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
    pub core_version: String,
    pub loan_id: String,
    pub loan_name: String,
    pub snapshot_date: String,
    pub highlights: ServicingHighlights,
    pub summary: ServicingSummary,
    pub tila: TilaDisclosure,
    pub bills: Vec<ServicingBill>,
    pub deposit_traces: Vec<DepositAllocationTrace>,
    pub fee_ledger: Vec<ServicingFeeRecord>,
    pub interest_adjustments: Vec<ServicingInterestAdjustmentRecord>,
    pub accrual_lines: Vec<AccrualStretchLine>,
    pub closing_snapshot: ServicingOpeningState,
    pub markdown_explanation: String,
}

/// One daily row in a payoff letter schedule (#40).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PayoffScheduleDay {
    pub date: String,
    pub remaining_principal_cents: i64,
    pub accrued_interest_cents: i64,
    pub unpaid_fees_cents: i64,
    pub payoff_quote_cents: i64,
}

/// Exact day-by-day payoff letter schedule from `fromDate` through `throughDate` (#40).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PayoffScheduleReport {
    pub core_version: String,
    pub loan_id: String,
    pub from_date: String,
    pub through_date: String,
    pub days: Vec<PayoffScheduleDay>,
}

/// Per-loan outcome in a batch servicing call (#40).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ServicingPortfolioItem {
    #[serde(rename_all = "camelCase")]
    Ok {
        loan_id: String,
        report: Box<ServicingEvaluationReport>,
    },
    #[serde(rename_all = "camelCase")]
    Error {
        loan_id: String,
        error: String,
    },
}

/// Batch servicing result containing all loans plus error counts without aborting on bad records (#40).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServicingPortfolioReport {
    pub core_version: String,
    pub total_loans: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub items: Vec<ServicingPortfolioItem>,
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

fn periodic_level_payment_cents_exact(
    principal_cents: i64,
    rate_millionths: i64,
    periods: u32,
    freq: PaymentFrequency,
) -> i64 {
    if periods == 0 || principal_cents <= 0 {
        return 0;
    }
    if freq == PaymentFrequency::Monthly && rate_millionths % 100 == 0 {
        return level_payment_cents(principal_cents, rate_millionths / 100, periods);
    }
    if rate_millionths == 0 {
        return (principal_cents + periods as i64 - 1) / periods as i64;
    }
    let r = (rate_millionths as f64) / 1_000_000.0 / freq.periods_per_year();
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

/// Solve exact level payment in cents over real due dates using the single-pass annuity recurrence (#24):
/// `g = prod_k (1 + r * f_k)`, `a = sum_k prod_{j>k} (1 + r * f_j)`, `pmt = round((P * g - B) / a)`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn solve_level_payment_on_dates(
    principal_cents: i64,
    rate_millionths: i64,
    start: Ymd,
    due_dates: &[Ymd],
    conv: DayCountConvention,
    anchor_day: Option<u8>,
    periods_per_year: u32,
    balloon_cents: i64,
) -> i64 {
    if due_dates.is_empty() || principal_cents <= 0 {
        return 0;
    }
    let amort_p = (principal_cents - balloon_cents).max(0);
    if rate_millionths == 0 {
        let n = due_dates.len() as i64;
        return (amort_p + n - 1) / n;
    }
    let r = (rate_millionths as f64) / 1_000_000.0;
    let mut g = 1.0_f64;
    let mut a = 0.0_f64;
    let mut prev = start;
    for &due in due_dates {
        let (yf_n, yf_d) = year_fraction_with_anchor(prev, due, conv, anchor_day, periods_per_year);
        let q = 1.0 + r * (yf_n as f64) / (yf_d as f64);
        g *= q;
        a = a * q + 1.0;
        prev = due;
    }
    if !g.is_finite() || !a.is_finite() || a <= 0.0 {
        return 0;
    }
    let pmt = ((principal_cents as f64) * g - (balloon_cents as f64)) / a;
    if !pmt.is_finite() || pmt < 0.0 || pmt > (i64::MAX as f64) {
        return 0;
    }
    pmt.round() as i64
}

/// Bills one payment may cover, oldest first. When extra money goes to principal, that is settled on the
/// payment date: the unpaid bills already open that day or, when none is open, the next one (#29).
fn bills_covered(
    bills: &[ServicingBill],
    bill_dates: &[(Ymd, Ymd)],
    eff: Ymd,
    excess_to_principal: bool,
) -> Vec<usize> {
    let unpaid: Vec<usize> = (0..bills.len())
        .filter(|&i| bills[i].remaining_due_cents > 0)
        .collect();
    if !excess_to_principal {
        return unpaid;
    }
    let open: Vec<usize> = unpaid
        .iter()
        .copied()
        .filter(|&i| bill_dates[i].0 <= eff)
        .collect();
    if open.is_empty() {
        unpaid.into_iter().take(1).collect()
    } else {
        open
    }
}

fn validate_bucket_list(buckets: &[String], field_name: &str) -> Result<(), String> {
    let mut seen = HashSet::new();
    for bucket in buckets {
        match bucket.as_str() {
            "FEES" | "INTEREST" | "PRINCIPAL" => {
                if !seen.insert(bucket.as_str()) {
                    return Err(format!(
                        "Duplicate {} bucket '{}'; each of FEES, INTEREST, PRINCIPAL may appear at most once",
                        field_name, bucket
                    ));
                }
            }
            _ => {
                return Err(format!(
                    "Invalid {} bucket '{}'; expected one of FEES, INTEREST, PRINCIPAL",
                    field_name, bucket
                ));
            }
        }
    }
    Ok(())
}

fn event_known_on(entered_date: &Option<String>, as_known_on: Option<Ymd>) -> Result<bool, String> {
    let Some(cutoff) = as_known_on else {
        return Ok(true);
    };
    let Some(ed_str) = entered_date else {
        return Ok(true);
    };
    let ed = Ymd::parse(ed_str).ok_or_else(|| format!("Invalid enteredDate: {}", ed_str))?;
    Ok(ed <= cutoff)
}

#[derive(Clone, Debug)]
struct DatedFeeState {
    id: String,
    effective_date: Ymd,
    amount_cents: i64,
    kind: DatedFeeKind,
    waived_date: Option<Ymd>,
    paid_cents: i64,
    paid_by: Vec<String>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct AmortizedPayoffQuote {
    pub effective_rem_prin: i64,
    pub total_unpaid_interest: i64,
    pub payoff_total: i64,
    pub prepaid_overpayment: i64,
}

#[allow(clippy::too_many_arguments)]
fn compute_amortized_payoff_as_of(
    as_of: Ymd,
    start: Ymd,
    opening_principal: i64,
    opening_unpaid_interest: i64,
    bal_mods: &[(Ymd, i64)],
    total_paid_principal: i64,
    forgiven_principal: i64,
    forgiven_interest: i64,
    bills: &[ServicingBill],
    bill_dates: &[(Ymd, Ymd)],
    deferred_carried_after: &[i64],
    dated_fees: &[DatedFeeState],
    base_rate_m: i64,
    rate_overrides_m: &[(Ymd, i64)],
    conv: DayCountConvention,
    mode: RoundingMode,
    anchor_day: u8,
    periods_per_year: u32,
    trace: Option<&mut Vec<AccrualStretchLine>>,
) -> Result<AmortizedPayoffQuote, String> {
    let mut mod_as_of = 0i64;
    for &(md, amt) in bal_mods {
        if md <= as_of {
            mod_as_of = checked_add_i64(mod_as_of, amt, "modCentsAsOf")?;
        }
    }
    let rem_prin = checked_sub_i64(
        checked_sub_i64(
            checked_add_i64(opening_principal, mod_as_of, "remainingPrincipalCents")?,
            total_paid_principal,
            "remainingPrincipalCents",
        )?,
        forgiven_principal,
        "remainingPrincipalCents",
    )?
    .max(0);

    let mut unpaid_fees = 0i64;
    let mut unpaid_billed_interest = opening_unpaid_interest;
    let mut last_billed_idx: Option<usize> = None;
    let mut remaining_future_prepaid = 0i64;

    for (idx, (b, &(_, due_ymd))) in bills.iter().zip(bill_dates.iter()).enumerate() {
        if due_ymd <= as_of {
            unpaid_fees = checked_add_i64(
                unpaid_fees,
                (b.scheduled_fees_cents - b.paid_fees_cents).max(0),
                "unpaidFeesCents",
            )?;
            let rem_int = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
            unpaid_billed_interest =
                checked_add_i64(unpaid_billed_interest, rem_int, "unpaidBilledInterestCents")?;
            last_billed_idx = Some(idx);
        } else {
            remaining_future_prepaid = checked_add_i64(
                remaining_future_prepaid,
                b.paid_interest_cents,
                "futurePrepaidInterestCents",
            )?;
        }
    }
    for df in dated_fees {
        if df.effective_date <= as_of && df.waived_date.is_none_or(|wd| as_of < wd) {
            unpaid_fees = checked_add_i64(
                unpaid_fees,
                (df.amount_cents - df.paid_cents).max(0),
                "unpaidFeesCents",
            )?;
        }
    }

    let mut deferred_unpaid = last_billed_idx.map(|li| deferred_carried_after[li]).unwrap_or(0);
    if deferred_unpaid > 0 && remaining_future_prepaid > 0 {
        let offset = deferred_unpaid.min(remaining_future_prepaid);
        deferred_unpaid -= offset;
        remaining_future_prepaid -= offset;
    }
    unpaid_billed_interest =
        checked_add_i64(unpaid_billed_interest, deferred_unpaid, "unpaidBilledInterestCents")?;
    unpaid_billed_interest = (unpaid_billed_interest - forgiven_interest).max(0);

    let accrual_anchor = last_billed_idx.map(|i| bill_dates[i].1).unwrap_or(start);
    let stub_anchor_day = anchor_day;
    let (stub_unpaid, excess_future_prepaid) = if as_of > accrual_anchor && rem_prin > 0 {
        let (stub_gross, _) = accrue_across_rates_exact(
            rem_prin,
            accrual_anchor,
            as_of,
            base_rate_m,
            rate_overrides_m,
            conv,
            mode,
            Some(stub_anchor_day),
            periods_per_year,
            trace,
            Some("Amortized stub accrual"),
        )?;
        let offset = stub_gross.min(remaining_future_prepaid);
        (stub_gross - offset, remaining_future_prepaid - offset)
    } else {
        (0, remaining_future_prepaid)
    };

    let effective_rem_prin = (rem_prin - excess_future_prepaid).max(0);
    let prepaid_overpayment = (excess_future_prepaid - rem_prin).max(0);
    let total_unpaid_interest =
        checked_add_i64(unpaid_billed_interest, stub_unpaid, "accruedInterestToSnapshotCents")?;
    let payoff_total = checked_add_i64(
        checked_add_i64(effective_rem_prin, total_unpaid_interest, "payoffQuoteCents")?,
        unpaid_fees,
        "payoffQuoteCents",
    )?;

    Ok(AmortizedPayoffQuote {
        effective_rem_prin,
        total_unpaid_interest,
        payoff_total,
        prepaid_overpayment,
    })
}

pub fn evaluate_servicing_loan(input: &ServicingLoanInput) -> Result<ServicingEvaluationReport, String> {
    let start = Ymd::parse(&input.start_date)
        .ok_or_else(|| format!("Invalid startDate: {}", input.start_date))?;
    let snapshot = Ymd::parse(&input.snapshot_date)
        .ok_or_else(|| format!("Invalid snapshotDate: {}", input.snapshot_date))?;
    let as_known_on = match &input.as_known_on_date {
        Some(s) if !s.trim().is_empty() => {
            Some(Ymd::parse(s).ok_or_else(|| format!("Invalid asKnownOnDate: {}", s))?)
        }
        _ => None,
    };

    if !(1..=MAX_MONETARY_CENTS).contains(&input.principal_cents) {
        return Err(format!("principalCents must be 1..{}", MAX_MONETARY_CENTS));
    }
    if !(0..=MAX_MONETARY_CENTS).contains(&input.origination_fee_cents) {
        return Err(format!(
            "originationFeeCents must be 0..{}",
            MAX_MONETARY_CENTS
        ));
    }
    if !(0..=MAX_MONETARY_CENTS).contains(&input.small_balance_cents) {
        return Err(format!(
            "smallBalanceCents must be 0..{}",
            MAX_MONETARY_CENTS
        ));
    }
    if let Some(cp) = input.contract_payment_cents {
        if !(1..=MAX_MONETARY_CENTS).contains(&cp) {
            return Err(format!("contractPaymentCents must be 1..{}", MAX_MONETARY_CENTS));
        }
    }
    let early_window_days = input.early_payment_window_days.unwrap_or(15);
    if early_window_days > 365 {
        return Err("earlyPaymentWindowDays must be 0..=365".into());
    }

    let base_rate_m_raw = resolve_rate_millionths(input.annual_rate_bps, input.annual_rate_pct)?;
    let clamp_rate_m = |rm: i64| -> i64 {
        let mut out = rm;
        if let Some(floor) = input.rate_floor_bps {
            out = out.max(floor.saturating_mul(100));
        }
        if let Some(cap) = input.rate_cap_bps {
            out = out.min(cap.saturating_mul(100));
        }
        out.clamp(0, 10_000_000)
    };
    let base_rate_m = clamp_rate_m(base_rate_m_raw);

    let mut total_terms = input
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

    validate_bucket_list(&input.custom_waterfall, "customWaterfall")?;

    // Parse mid-life onboarding state (#35) if present
    let opening_parsed = if let Some(op) = &input.opening {
        let op_as_of = Ymd::parse(&op.as_of)
            .ok_or_else(|| format!("Invalid opening.asOf: {}", op.as_of))?;
        let op_next_due = Ymd::parse(&op.next_due_date)
            .ok_or_else(|| format!("Invalid opening.nextDueDate: {}", op.next_due_date))?;
        if !(0..=MAX_MONETARY_CENTS).contains(&op.principal_cents)
            || !(0..=MAX_MONETARY_CENTS).contains(&op.unpaid_interest_cents)
            || !(0..=MAX_MONETARY_CENTS).contains(&op.unpaid_fees_cents)
        {
            return Err("Opening balance fields out of supported range".into());
        }
        if op.payments_left == 0 || op.payments_left > 360 {
            return Err("opening.paymentsLeft must be 1..360".into());
        }
        let mut parsed_unpaid_bills = Vec::with_capacity(op.unpaid_bills.len());
        for ub in &op.unpaid_bills {
            let d = Ymd::parse(&ub.due_date)
                .ok_or_else(|| format!("Invalid opening unpaidBill dueDate: {}", ub.due_date))?;
            if !(1..=MAX_MONETARY_CENTS).contains(&ub.remaining_cents) {
                return Err("opening.unpaidBills remainingCents out of range".into());
            }
            parsed_unpaid_bills.push((d, ub.remaining_cents));
        }
        Some((op_as_of, op_next_due, op, parsed_unpaid_bills))
    } else {
        None
    };

    // Parse explicit rate overrides (filtered by as_known_on)
    let mut rate_overrides_m: Vec<(Ymd, i64)> = Vec::new();
    let mut rate_recalc_dates: HashMap<Ymd, RateChangePaymentRule> = HashMap::new();
    for r in &input.rate_overrides {
        if !event_known_on(&r.entered_date, as_known_on)? {
            continue;
        }
        let d = Ymd::parse(&r.effective_date)
            .ok_or_else(|| format!("Invalid rate override date: {}", r.effective_date))?;
        let rm = clamp_rate_m(resolve_rate_millionths(r.annual_rate_bps, r.annual_rate_pct)?);
        rate_overrides_m.push((d, rm));
        rate_recalc_dates.insert(d, RateChangePaymentRule::Recalculate);
    }

    // Parse dated `changes` (#34 & #40) in chronological order, honoring `as_known_on` and `snapshot`
    struct ParsedChange<'a> {
        eff: Ymd,
        idx: usize,
        change: &'a ServicingChange,
    }
    let mut parsed_changes: Vec<ParsedChange<'_>> = Vec::new();
    for (idx, ch) in input.changes.iter().enumerate() {
        let (eff_str, entered) = match ch {
            ServicingChange::Skip { effective_date, entered_date, .. }
            | ServicingChange::DueDate { effective_date, entered_date, .. }
            | ServicingChange::Payment { effective_date, entered_date, .. }
            | ServicingChange::Rate { effective_date, entered_date, .. }
            | ServicingChange::Term { effective_date, entered_date, .. }
            | ServicingChange::AccrualSuspend { effective_date, entered_date, .. }
            | ServicingChange::AccrualResume { effective_date, entered_date, .. }
            | ServicingChange::Forgive { effective_date, entered_date, .. }
            | ServicingChange::ReAge { effective_date, entered_date, .. }
            | ServicingChange::Cancel { effective_date, entered_date, .. } => (effective_date, entered_date),
        };
        if !event_known_on(entered, as_known_on)? {
            continue;
        }
        let eff = Ymd::parse(eff_str).ok_or_else(|| format!("Invalid change effectiveDate: {}", eff_str))?;
        parsed_changes.push(ParsedChange { eff, idx, change: ch });
    }
    parsed_changes.sort_by_key(|c| (c.eff, c.idx));

    // Lifecycle flags & dated forgiveness / cancellation / re-age events
    let mut accrual_suspended_as_of_snapshot = false;
    let mut cancel_date_as_of: Option<Ymd> = None;
    let mut forgive_events: Vec<(Ymd, usize, i64, i64, i64, bool)> = Vec::new();
    let mut re_age_events: Vec<(Ymd, bool)> = Vec::new();
    let mut active_rate_before_suspend_m = base_rate_m;

    // Dated rate/suspend/resume changes feed into `rate_overrides_m`
    for pc in &parsed_changes {
        match pc.change {
            ServicingChange::Rate {
                annual_rate_bps,
                annual_rate_pct,
                until,
                payment,
                ..
            } => {
                let prev_rate = rate_overrides_m
                    .iter()
                    .rev()
                    .find(|(d, _)| *d <= pc.eff)
                    .map(|(_, r)| *r)
                    .unwrap_or(base_rate_m);
                let rm = clamp_rate_m(resolve_rate_millionths(*annual_rate_bps, *annual_rate_pct)?);
                rate_overrides_m.push((pc.eff, rm));
                rate_recalc_dates.insert(pc.eff, *payment);
                active_rate_before_suspend_m = rm;
                if let Some(u_str) = until {
                    let ud = Ymd::parse(u_str).ok_or_else(|| format!("Invalid rate change until date: {}", u_str))?;
                    rate_overrides_m.push((ud, prev_rate));
                    rate_recalc_dates.insert(ud, *payment);
                }
            }
            ServicingChange::AccrualSuspend { .. } => {
                if pc.eff <= snapshot {
                    accrual_suspended_as_of_snapshot = true;
                }
                let prev_rate = rate_overrides_m
                    .iter()
                    .rev()
                    .find(|(d, _)| *d <= pc.eff)
                    .map(|(_, r)| *r)
                    .unwrap_or(base_rate_m);
                active_rate_before_suspend_m = prev_rate;
                rate_overrides_m.push((pc.eff, 0));
                rate_recalc_dates.insert(pc.eff, RateChangePaymentRule::Keep);
            }
            ServicingChange::AccrualResume { .. } => {
                if pc.eff <= snapshot {
                    accrual_suspended_as_of_snapshot = false;
                }
                rate_overrides_m.push((pc.eff, active_rate_before_suspend_m));
                rate_recalc_dates.insert(pc.eff, RateChangePaymentRule::Keep);
            }
            ServicingChange::Forgive {
                principal_cents,
                interest_cents,
                fees_cents,
                forgive_remaining,
                ..
            } => {
                if *principal_cents < 0
                    || *interest_cents < 0
                    || *fees_cents < 0
                    || *principal_cents > MAX_MONETARY_CENTS
                    || *interest_cents > MAX_MONETARY_CENTS
                    || *fees_cents > MAX_MONETARY_CENTS
                {
                    return Err("Forgive amounts must be 0..MAX_MONETARY_CENTS".into());
                }
                if pc.eff <= snapshot {
                    forgive_events.push((
                        pc.eff,
                        pc.idx,
                        *principal_cents,
                        *interest_cents,
                        *fees_cents,
                        *forgive_remaining,
                    ));
                }
            }
            ServicingChange::ReAge { move_missed_to_end, .. } => {
                if pc.eff <= snapshot {
                    re_age_events.push((pc.eff, *move_missed_to_end));
                }
            }
            ServicingChange::Cancel { .. } if pc.eff <= snapshot && cancel_date_as_of.is_none() => {
                cancel_date_as_of = Some(pc.eff);
            }
            _ => {}
        }
    }
    rate_overrides_m.sort_by_key(|(d, _)| *d);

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

    let mut skipped_set: HashSet<u32> = input.skipped_periods.iter().copied().collect();
    let mut skip_interest_rule_by_period: HashMap<u32, SkipInterestRule> = HashMap::new();

    // Pre-build initial origination due-date schedule (before dated `changes` so TILA disclosure stays true to origination!)
    let mut orig_due_dates: Vec<Ymd> = Vec::with_capacity(total_terms as usize);
    let mut prev_orig_due = start;
    for period in 1..=total_terms {
        let due = due_override_map
            .get(&period)
            .copied()
            .unwrap_or_else(|| input.payment_frequency.due_date_for_period(start, period));
        if due < prev_orig_due {
            return Err(format!(
                "Bill #{} dueDate {} precedes previous period end {}",
                period, due, prev_orig_due
            ));
        }
        orig_due_dates.push(due);
        prev_orig_due = due;
    }

    let ppy_u32 = input.payment_frequency.periods_per_year_u32();
    let first_due_anchor_day = orig_due_dates
        .iter()
        .take(4)
        .map(|d| d.day)
        .max()
        .unwrap_or(start.day);

    // Solve origination regular payment (#24):
    // 1. Honor explicit `contractPaymentCents` if provided.
    // 2. Otherwise for actual-day conventions (`ACTUAL_*`), solve exact level payment over real due dates.
    // 3. For 30/360 equal-period schedules, use standard level payment formula (identical to exact recurrence on equal months).
    let amortizing_terms = (total_terms - input.interest_only_periods).max(1);
    let calc_pmt_equal = |bal: i64, rate_m: i64, terms: u32| -> i64 {
        let amort_p = (bal - balloon_cents).max(0);
        let base_pmt = periodic_level_payment_cents_exact(amort_p, rate_m, terms, input.payment_frequency);
        let balloon_int = if balloon_cents > 0 && rate_m > 0 {
            ((balloon_cents as f64) * (rate_m as f64) / 1_000_000.0 / input.payment_frequency.periods_per_year())
                .round() as i64
        } else {
            0
        };
        base_pmt + balloon_int
    };
    let use_real_dates_solver = input.billing_model != BillingModel::MonthlyOnBalance
        && (matches!(
            input.convention,
            DayCountConvention::Actual365
                | DayCountConvention::Actual360
                | DayCountConvention::ActualActual
        ) || (input.convention == DayCountConvention::ActualActualIcma && !due_override_map.is_empty()));

    let initial_pmt = if let Some(cp) = input.contract_payment_cents {
        cp
    } else if use_real_dates_solver && input.interest_only_periods == 0 && skipped_set.is_empty() {
        solve_level_payment_on_dates(
            input.principal_cents,
            base_rate_m,
            start,
            &orig_due_dates,
            input.convention,
            Some(first_due_anchor_day),
            ppy_u32,
            balloon_cents,
        )
    } else {
        calc_pmt_equal(input.principal_cents, base_rate_m, amortizing_terms)
    };

    // Build TILA disclosure strictly from origination terms (12 CFR § 1026.17(b) / #3 / #24 / #27)
    let mut tila_rows: Vec<TilaPaymentRow> = Vec::with_capacity(orig_due_dates.len());
    let mut orig_bal = input.principal_cents;
    let mut orig_deferred = 0i64;
    let mut orig_prev = start;
    for (idx, &due) in orig_due_dates.iter().enumerate() {
        let period = (idx + 1) as u32;
        let is_io = period <= input.interest_only_periods;
        let p_int = try_interest_cents_exact(
            orig_bal,
            base_rate_m,
            orig_prev,
            due,
            input.convention,
            input.rounding_mode,
            Some(first_due_anchor_day),
            ppy_u32,
        )?;
        let total_int = checked_add_i64(p_int, orig_deferred, "tilaInterestCents")?;
        let (int_c, prin_c) = if period == total_terms {
            orig_deferred = 0;
            (total_int, orig_bal)
        } else if is_io {
            orig_deferred = 0;
            (total_int, 0)
        } else {
            // Issue #23: never disclose a regular bill above the contract/solved level payment
            let target_pmt = initial_pmt.max(0);
            let ib = total_int.min(target_pmt);
            orig_deferred = total_int - ib;
            let max_non_balloon = (orig_bal - balloon_cents).max(0);
            (ib, (target_pmt - ib).min(max_non_balloon))
        };
        let pmt_c = checked_add_i64(int_c, prin_c, "tilaPaymentCents")?;
        orig_bal = (orig_bal - prin_c).max(0);
        tila_rows.push(TilaPaymentRow {
            payment_number: period,
            payment_date: due.to_iso(),
            payment_amount_cents: pmt_c,
            principal_cents: prin_c,
            interest_cents: int_c,
            fees_cents: 0,
            balance_cents: orig_bal,
        });
        orig_prev = due;
    }
    let tila = generate_tila_disclosure_dated(
        start,
        input.principal_cents,
        input.origination_fee_cents,
        tila_rows,
        input.payment_frequency.periods_per_year(),
    )?;

    // Build active servicing due-date schedule (applying onboarding #35 and dated `changes` #34!)
    let mut active_due_dates: Vec<Ymd> = Vec::new();
    let mut active_change_ids: Vec<Vec<String>> = Vec::new();
    let mut period_anchor_days: Vec<u8> = Vec::new();
    let mut schedule_start = start;
    let mut initial_balance = input.principal_cents;
    let mut opening_unpaid_interest = 0i64;
    let mut opening_unpaid_fees = 0i64;
    let mut onboarding_unpaid_count = 0usize;

    if let Some((op_as_of, op_next_due, op, parsed_unpaid_bills)) = &opening_parsed {
        schedule_start = *op_as_of;
        initial_balance = op.principal_cents;
        opening_unpaid_interest = op.unpaid_interest_cents;
        opening_unpaid_fees = op.unpaid_fees_cents;
        onboarding_unpaid_count = parsed_unpaid_bills.len();
        for &(ub_due, _) in parsed_unpaid_bills {
            active_due_dates.push(ub_due);
            active_change_ids.push(Vec::new());
            period_anchor_days.push(ub_due.day);
        }
        for k in 0..op.payments_left {
            let d = if k == 0 {
                *op_next_due
            } else {
                input.payment_frequency.due_date_for_period(*op_next_due, k)
            };
            active_due_dates.push(d);
            active_change_ids.push(Vec::new());
            period_anchor_days.push(op_next_due.day);
        }
    } else {
        for &d in &orig_due_dates {
            active_due_dates.push(d);
            active_change_ids.push(Vec::new());
            period_anchor_days.push(first_due_anchor_day);
        }
    }

    // Apply structural dated changes (`SKIP`, `DUE_DATE`, `TERM`, `PAYMENT`) that never alter bills due before `effectiveDate` (#34)
    let mut dated_payment_changes: Vec<(String, Ymd, Ymd, Option<Ymd>, i64)> = Vec::new();
    let mut term_recalc_after: Vec<(Ymd, TermChangePaymentRule, String)> = Vec::new();
    for pc in &parsed_changes {
        if pc.eff > snapshot {
            continue;
        }
        match pc.change {
            ServicingChange::Skip {
                id,
                due_date,
                interest,
                extend_term,
                ..
            } => {
                let target_due = Ymd::parse(due_date)
                    .ok_or_else(|| format!("Invalid SKIP dueDate: {}", due_date))?;
                if target_due < pc.eff {
                    continue;
                }
                if let Some(pos) = active_due_dates.iter().position(|&d| d == target_due) {
                    let pno = (pos + 1) as u32;
                    skipped_set.insert(pno);
                    skip_interest_rule_by_period.insert(pno, *interest);
                    active_change_ids[pos].push(id.clone());
                    if *extend_term && active_due_dates.len() < 360 {
                        let last = *active_due_dates.last().unwrap();
                        let last_anchor = *period_anchor_days.last().unwrap_or(&last.day);
                        let next_d = if input.payment_frequency == PaymentFrequency::Monthly {
                            last.add_months(1, Some(last_anchor))
                        } else {
                            input.payment_frequency.due_date_for_period(last, 1)
                        };
                        active_due_dates.push(next_d);
                        active_change_ids.push(vec![id.clone()]);
                        period_anchor_days.push(last_anchor);
                    }
                }
            }
            ServicingChange::DueDate {
                id,
                due_date,
                new_due_date,
                ..
            } => {
                let target_due = Ymd::parse(due_date)
                    .ok_or_else(|| format!("Invalid DUE_DATE dueDate: {}", due_date))?;
                let new_due = Ymd::parse(new_due_date)
                    .ok_or_else(|| format!("Invalid DUE_DATE newDueDate: {}", new_due_date))?;
                if target_due < pc.eff {
                    continue;
                }
                if let Some(pos) = active_due_dates.iter().position(|&d| d == target_due) {
                    // Preserve prior anchor day for the transition period itself (B4: April 15 -> June 1 uses 15th),
                    // then follow `new_due.day` for all subsequent bills!
                    let prev_anchor = period_anchor_days[pos];
                    active_due_dates[pos] = new_due;
                    active_change_ids[pos].push(id.clone());
                    period_anchor_days[pos] = prev_anchor;
                    for k in (pos + 1)..active_due_dates.len() {
                        let step = (k - pos) as u32;
                        let shifted = if input.payment_frequency == PaymentFrequency::Monthly {
                            new_due.add_months(step as i32, Some(new_due.day))
                        } else {
                            input.payment_frequency.due_date_for_period(new_due, step)
                        };
                        active_due_dates[k] = shifted;
                        active_change_ids[k].push(id.clone());
                        period_anchor_days[k] = new_due.day;
                    }
                }
            }
            ServicingChange::Term {
                id,
                add_payments,
                payment,
                ..
            } => {
                for _ in 0..*add_payments {
                    if active_due_dates.len() >= 360 {
                        break;
                    }
                    let last = *active_due_dates.last().unwrap();
                    let last_anchor = *period_anchor_days.last().unwrap_or(&last.day);
                    let next_d = if input.payment_frequency == PaymentFrequency::Monthly {
                        last.add_months(1, Some(last_anchor))
                    } else {
                        input.payment_frequency.due_date_for_period(last, 1)
                    };
                    active_due_dates.push(next_d);
                    active_change_ids.push(vec![id.clone()]);
                    period_anchor_days.push(last_anchor);
                }
                term_recalc_after.push((pc.eff, *payment, id.clone()));
            }
            ServicingChange::Payment {
                id,
                payment_cents,
                first_due_date,
                last_due_date,
                ..
            } => {
                if !(0..=MAX_MONETARY_CENTS).contains(payment_cents) {
                    return Err("PAYMENT change paymentCents out of range".into());
                }
                let fd = Ymd::parse(first_due_date)
                    .ok_or_else(|| format!("Invalid PAYMENT firstDueDate: {}", first_due_date))?;
                let ld = match last_due_date {
                    Some(s) => Some(Ymd::parse(s).ok_or_else(|| format!("Invalid PAYMENT lastDueDate: {}", s))?),
                    None => None,
                };
                dated_payment_changes.push((id.clone(), pc.eff, fd, ld, *payment_cents));
            }
            ServicingChange::Rate { id, until, .. } => {
                let until_d = until.as_ref().and_then(|s| Ymd::parse(s));
                for (pos, &due) in active_due_dates.iter().enumerate() {
                    if due >= pc.eff && until_d.is_none_or(|u| due < u) && !active_change_ids[pos].contains(id) {
                        active_change_ids[pos].push(id.clone());
                    }
                }
            }
            ServicingChange::AccrualSuspend { id, .. } | ServicingChange::AccrualResume { id, .. } => {
                for (pos, &due) in active_due_dates.iter().enumerate() {
                    if due >= pc.eff && !active_change_ids[pos].contains(id) {
                        active_change_ids[pos].push(id.clone());
                    }
                }
            }
            _ => {}
        }
    }
    total_terms = active_due_dates.len() as u32;

    // Map per-term fees
    let mut fee_map: HashMap<u32, i64> = HashMap::new();
    for f in &input.per_term_fees {
        if !(0..=MAX_MONETARY_CENTS).contains(&f.fee_cents) {
            return Err(format!("Per-term fee must be 0..{}", MAX_MONETARY_CENTS));
        }
        let entry = fee_map.entry(f.period).or_insert(0);
        *entry = checked_add_i64(*entry, f.fee_cents, "perTermFees")?;
        if *entry > MAX_MONETARY_CENTS {
            return Err(format!("Combined per-term fees exceed {}", MAX_MONETARY_CENTS));
        }
    }

    // Parse dated fees (#33) + opening unpaid fees (#35)
    let mut dated_fees: Vec<DatedFeeState> = Vec::new();
    if opening_unpaid_fees > 0 {
        dated_fees.push(DatedFeeState {
            id: "OPENING_FEES".into(),
            effective_date: schedule_start,
            amount_cents: opening_unpaid_fees,
            kind: DatedFeeKind::Other,
            waived_date: None,
            paid_cents: 0,
            paid_by: Vec::new(),
        });
    }
    for f in &input.fees {
        if !event_known_on(&f.entered_date, as_known_on)? {
            continue;
        }
        let eff = Ymd::parse(&f.effective_date)
            .ok_or_else(|| format!("Invalid fee effectiveDate for {}: {}", f.id, f.effective_date))?;
        if !(0..=MAX_MONETARY_CENTS).contains(&f.amount_cents) {
            return Err(format!("Fee {} amountCents out of range", f.id));
        }
        let waived = match &f.waived_date {
            Some(s) if !s.trim().is_empty() => {
                Some(Ymd::parse(s).ok_or_else(|| format!("Invalid fee waivedDate for {}: {}", f.id, s))?)
            }
            _ => None,
        };
        dated_fees.push(DatedFeeState {
            id: f.id.clone(),
            effective_date: eff,
            amount_cents: f.amount_cents,
            kind: f.kind,
            waived_date: waived,
            paid_cents: 0,
            paid_by: Vec::new(),
        });
    }
    dated_fees.sort_by_key(|f| f.effective_date);

    // Parse dated interest adjustments (#41, filtered by as_known_on)
    let mut parsed_int_adjs: Vec<(Ymd, usize, &ServicingInterestAdjustment)> = Vec::new();
    for (idx, adj) in input.interest_adjustments.iter().enumerate() {
        if !event_known_on(&adj.entered_date, as_known_on)? {
            continue;
        }
        let eff = Ymd::parse(&adj.effective_date)
            .ok_or_else(|| format!("Invalid interestAdjustment effectiveDate for {}: {}", adj.id, adj.effective_date))?;
        if !adj.amount_cents.checked_abs().is_some_and(|v| v <= MAX_MONETARY_CENTS) {
            return Err(format!("Interest adjustment {} amountCents out of range", adj.id));
        }
        parsed_int_adjs.push((eff, idx, adj));
    }
    parsed_int_adjs.sort_by_key(|(d, idx, _)| (*d, *idx));
    let mut total_interest_adjustments_cents = 0i64;
    let mut interest_adjustment_records: Vec<ServicingInterestAdjustmentRecord> =
        Vec::with_capacity(parsed_int_adjs.len());
    for &(eff, _, adj) in &parsed_int_adjs {
        let applied = eff <= snapshot;
        if applied {
            total_interest_adjustments_cents = checked_add_i64(
                total_interest_adjustments_cents,
                adj.amount_cents,
                "totalInterestAdjustmentsCents",
            )?;
        }
        interest_adjustment_records.push(ServicingInterestAdjustmentRecord {
            id: adj.id.clone(),
            effective_date: eff.to_iso(),
            amount_cents: adj.amount_cents,
            reason: adj.reason.clone(),
            applied_as_of_snapshot: applied,
        });
    }

    // Parse balance modifications (filtered by as_known_on)
    let mut bal_mods: Vec<(Ymd, i64)> = Vec::new();
    for bm in &input.balance_modifications {
        if !event_known_on(&bm.entered_date, as_known_on)? {
            continue;
        }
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

    // 1. Build scheduled bills (Issue #23: never bill more than agreed payment; carry excess interest forward)
    let mut current_pmt = initial_pmt;
    let mut current_rate_m = base_rate_m;
    let mut balance = initial_balance;
    let mut prev_due = schedule_start;
    let mut bills: Vec<ServicingBill> = Vec::with_capacity(total_terms as usize);
    let mut bill_dates: Vec<(Ymd, Ymd)> = Vec::with_capacity(total_terms as usize);
    let mut deferred_carried_after: Vec<i64> = Vec::with_capacity(total_terms as usize);
    let mut deferred_interest: i64 = 0;

    let mut applied_term_recalcs: HashSet<usize> = HashSet::new();
    let mut mod_idx = 0usize;
    while mod_idx < bal_mods.len() && bal_mods[mod_idx].0 < schedule_start {
        mod_idx += 1;
    }

    for (idx, &due) in active_due_dates.iter().enumerate() {
        let period = (idx + 1) as u32;
        let anchor_d = period_anchor_days[idx];
        let mut cids = active_change_ids[idx].clone();

        // Onboarding unpaid past-due bills (#35)
        if let Some((_, _, _, ref ub_list)) = opening_parsed {
            if idx < onboarding_unpaid_count {
                let (_, rem_c) = ub_list[idx];
                let open_ymd = due;
                bill_dates.push((open_ymd, due));
                deferred_carried_after.push(0);
                bills.push(ServicingBill {
                    bill_no: period,
                    period_start: due.to_iso(),
                    open_date: open_ymd.to_iso(),
                    due_date: due.to_iso(),
                    annual_rate_bps: (current_rate_m + 50) / 100,
                    opening_balance_cents: balance,
                    balance_mod_cents: 0,
                    scheduled_interest_cents: 0,
                    scheduled_fees_cents: 0,
                    scheduled_principal_cents: rem_c,
                    total_due_cents: rem_c,
                    paid_interest_cents: 0,
                    paid_fees_cents: 0,
                    paid_principal_cents: 0,
                    total_paid_cents: 0,
                    remaining_due_cents: rem_c,
                    closing_balance_cents: balance,
                    status: "UPCOMING".into(),
                    days_past_due: 0,
                    split_payment: false,
                    payments: Vec::new(),
                    change_ids: cids,
                });
                continue;
            }
        }

        let period_start = prev_due;
        if due < period_start {
            return Err(format!(
                "Bill #{} dueDate {} precedes previous period end {}",
                period, due, period_start
            ));
        }

        let opening_before_mod = balance;
        let mut mod_delta = 0i64;
        let mut period_mods: Vec<(Ymd, i64)> = Vec::new();
        while mod_idx < bal_mods.len() && bal_mods[mod_idx].0 <= due {
            let (md, amt) = bal_mods[mod_idx];
            mod_idx += 1;
            if md <= snapshot {
                mod_delta = checked_add_i64(mod_delta, amt, "balanceModCents")?;
                period_mods.push((md, amt));
            }
        }

        let mut period_accrued = 0i64;
        if input.billing_model == BillingModel::MonthlyOnBalance {
            let bal_at_due = checked_add_i64(opening_before_mod, mod_delta, "openingBalanceCents")?.max(0);
            if bal_at_due > 0 {
                let rate_at_due = rate_overrides_m
                    .iter()
                    .rev()
                    .find(|(d, _)| *d <= due)
                    .map(|(_, r)| *r)
                    .unwrap_or(base_rate_m);
                let num = (bal_at_due as i128)
                    .checked_mul(rate_at_due as i128)
                    .ok_or_else(|| "MonthlyOnBalance scheduled interest overflow".to_string())?;
                let den = (ppy_u32 as i128) * 1_000_000i128;
                period_accrued = i128_to_i64_checked(
                    round_rational(num, den, input.rounding_mode),
                    "periodAccruedInterestCents",
                )?;
            }
        } else {
            // Accrue period interest day-by-day across mid-period balance mods & rate overrides
            let mut seg_bal = opening_before_mod;
            let mut seg_cursor = period_start;
            for &(md, amt) in &period_mods {
                if md > seg_cursor {
                    if seg_bal > 0 {
                        let (seg_int, _) = accrue_across_rates_exact(
                            seg_bal,
                            seg_cursor,
                            md,
                            base_rate_m,
                            &rate_overrides_m,
                            input.convention,
                            input.rounding_mode,
                            Some(anchor_d),
                            ppy_u32,
                            None,
                            None,
                        )?;
                        period_accrued = checked_add_i64(period_accrued, seg_int, "periodAccruedInterestCents")?;
                    }
                    seg_cursor = md;
                }
                seg_bal = checked_add_i64(seg_bal, amt, "segmentBalanceCents")?.max(0);
            }
            if due > seg_cursor && seg_bal > 0 {
                let (tail_int, _) = accrue_across_rates_exact(
                    seg_bal,
                    seg_cursor,
                    due,
                    base_rate_m,
                    &rate_overrides_m,
                    input.convention,
                    input.rounding_mode,
                    Some(anchor_d),
                    ppy_u32,
                    None,
                    None,
                )?;
                period_accrued = checked_add_i64(period_accrued, tail_int, "periodAccruedInterestCents")?;
            }
        }

        let adjusted_balance = checked_add_i64(opening_before_mod, mod_delta, "openingBalanceCents")?.max(0);
        if adjusted_balance > MAX_MONETARY_CENTS {
            return Err(format!("Adjusted principal balance exceeds {}", MAX_MONETARY_CENTS));
        }
        balance = adjusted_balance;

        // Check dated TERM recalculations taking effect on or before `due`
        for (ti, (t_eff, t_rule, t_id)) in term_recalc_after.iter().enumerate() {
            if !applied_term_recalcs.contains(&ti) && *t_eff <= due {
                applied_term_recalcs.insert(ti);
                if *t_rule == TermChangePaymentRule::Recalculate && balance > 0 {
                    let rem_terms = total_terms.saturating_sub(period) + 1;
                    current_pmt = calc_pmt_equal(balance, current_rate_m, rem_terms);
                    cids.push(t_id.clone());
                }
            }
        }

        // Effective rate at period start (respecting RateChangePaymentRule!)
        let new_rate_entry = rate_overrides_m
            .iter()
            .rev()
            .find(|(d, _)| *d <= period_start)
            .copied();
        let new_rate_m = new_rate_entry.map(|(_, r)| r).unwrap_or(base_rate_m);
        let rate_rule = new_rate_entry
            .and_then(|(d, _)| rate_recalc_dates.get(&d).copied())
            .unwrap_or(RateChangePaymentRule::Recalculate);

        let mut scra_interest_reduction = 0i64;
        if new_rate_m != current_rate_m || mod_delta != 0 {
            if new_rate_m != current_rate_m && rate_rule == RateChangePaymentRule::ReduceByInterestSaved {
                // 50 U.S.C. § 3937(a) SCRA payment reduction: reduce payment by exact interest forgiven this period
                let old_int = try_interest_cents_exact(
                    balance,
                    current_rate_m,
                    period_start,
                    due,
                    input.convention,
                    input.rounding_mode,
                    Some(anchor_d),
                    ppy_u32,
                )?;
                scra_interest_reduction = (old_int - period_accrued).max(0);
            } else if (new_rate_m != current_rate_m && rate_rule == RateChangePaymentRule::Recalculate)
                || mod_delta != 0
            {
                let rem_amort_terms = total_terms.saturating_sub(period.max(input.interest_only_periods + 1)) + 1;
                if balance > 0 && rem_amort_terms > 0 && input.contract_payment_cents.is_none() {
                    current_pmt = calc_pmt_equal(balance, new_rate_m, rem_amort_terms);
                }
            }
            if rate_rule != RateChangePaymentRule::ReduceByInterestSaved {
                current_rate_m = new_rate_m;
            }
        }
        // If active rate was lowered via SCRA ReduceByInterestSaved, compute per-bill interest reduction
        let active_scra_rate = new_rate_entry.and_then(|(d, r)| {
            if rate_recalc_dates.get(&d) == Some(&RateChangePaymentRule::ReduceByInterestSaved) && r < base_rate_m {
                Some(r)
            } else {
                None
            }
        });
        if scra_interest_reduction == 0 {
            if let Some(scra_r) = active_scra_rate {
                let old_int = try_interest_cents_exact(
                    balance,
                    base_rate_m,
                    period_start,
                    due,
                    input.convention,
                    input.rounding_mode,
                    Some(anchor_d),
                    ppy_u32,
                )?;
                let new_int = try_interest_cents_exact(
                    balance,
                    scra_r,
                    period_start,
                    due,
                    input.convention,
                    input.rounding_mode,
                    Some(anchor_d),
                    ppy_u32,
                )?;
                scra_interest_reduction = (old_int - new_int).max(0);
            }
        }

        // Dated PAYMENT change override (#34)
        let mut dated_pmt_override: Option<i64> = None;
        for (cid, c_eff, fd, ld, p_cents) in &dated_payment_changes {
            if due >= *c_eff && due >= *fd && ld.is_none_or(|l| due <= l) {
                dated_pmt_override = Some(*p_cents);
                cids.push(cid.clone());
            }
        }

        let scheduled_fees = *fee_map.get(&period).unwrap_or(&0);
        let is_skipped = skipped_set.contains(&period) && period < total_terms;
        let is_io = period <= input.interest_only_periods && opening_parsed.is_none();

        let (scheduled_interest, scheduled_principal) = if is_skipped {
            let s_rule = skip_interest_rule_by_period
                .get(&period)
                .copied()
                .unwrap_or(SkipInterestRule::NextPayments);
            if s_rule != SkipInterestRule::Waived {
                deferred_interest = checked_add_i64(deferred_interest, period_accrued, "deferredInterestCents")?;
            }
            (0i64, 0i64)
        } else {
            let total_int = checked_add_i64(period_accrued, deferred_interest, "scheduledInterestCents")?;
            if period == total_terms {
                deferred_interest = 0;
                (total_int, balance)
            } else if is_io {
                deferred_interest = 0;
                (total_int, 0)
            } else {
                let base_target = dated_pmt_override
                    .or_else(|| pay_override_map.get(&period).copied())
                    .unwrap_or(current_pmt);
                let target_pmt = (base_target - scra_interest_reduction).max(0);
                // Issue #23: never bill more than the agreed payment; carry excess interest forward
                let int_billed = total_int.min(target_pmt);
                deferred_interest = total_int - int_billed;
                let max_non_balloon = (balance - balloon_cents).max(0);
                (int_billed, (target_pmt - int_billed).min(max_non_balloon))
            }
        };

        let closing = (balance - scheduled_principal).max(0);
        // Issue #32: by default (`fees_count_toward_delinquency == false`), installment totalDue excludes fees
        let installment_due = checked_add_i64(scheduled_interest, scheduled_principal, "totalDueCents")?;
        let total_due = if input.fees_count_toward_delinquency {
            checked_add_i64(installment_due, scheduled_fees, "totalDueCents")?
        } else {
            installment_due
        };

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
            annual_rate_bps: (new_rate_m + 50) / 100,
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
            change_ids: cids,
        });
        balance = closing;
        prev_due = due;
    }

    // 2. Apply deposits chronologically (respecting as_known_on, returnedDate, applyTo, earlyInstallments, waterfallScope)
    let mut indexed_deposits: Vec<(Ymd, usize, &ServicingDeposit)> = Vec::new();
    for (idx, dep) in input.deposits.iter().enumerate() {
        if !event_known_on(&dep.entered_date, as_known_on)? {
            continue;
        }
        let eff = Ymd::parse(&dep.effective_date)
            .ok_or_else(|| format!("Invalid deposit date for {}: {}", dep.id, dep.effective_date))?;
        if !(0..=MAX_MONETARY_CENTS).contains(&dep.amount_cents) {
            return Err(format!(
                "Deposit {} amount must be 0..{}",
                dep.id, MAX_MONETARY_CENTS
            ));
        }
        validate_bucket_list(&dep.apply_to, "deposit.applyTo")?;
        for r in &dep.refunds {
            if Ymd::parse(&r.effective_date).is_none() {
                return Err(format!(
                    "Invalid refund date for {} on deposit {}: {}",
                    r.id, dep.id, r.effective_date
                ));
            }
            if !(0..=MAX_MONETARY_CENTS).contains(&r.amount_cents) {
                return Err(format!(
                    "Refund {} on deposit {} amount must be 0..{}",
                    r.id, dep.id, MAX_MONETARY_CENTS
                ));
            }
        }
        if let Some(rd_str) = &dep.returned_date {
            if Ymd::parse(rd_str).is_none() {
                return Err(format!("Invalid returnedDate on deposit {}: {}", dep.id, rd_str));
            }
        }
        indexed_deposits.push((eff, idx, dep));
    }
    indexed_deposits.sort_by_key(|(d, idx, _)| (*d, *idx));

    let mut total_refunded_cents = 0i64;
    let mut total_overpayment_cents = 0i64;
    let mut total_forgiven_cents = 0i64;
    let mut deposit_traces: Vec<DepositAllocationTrace> = Vec::with_capacity(indexed_deposits.len());
    let mut accrual_lines: Vec<AccrualStretchLine> = Vec::new();

    let default_waterfall: Vec<String> = if input.custom_waterfall.is_empty() {
        vec!["FEES".into(), "INTEREST".into(), "PRINCIPAL".into()]
    } else {
        input.custom_waterfall.clone()
    };

    let bal_mods_as_of_snapshot: Vec<(Ymd, i64)> = bal_mods
        .iter()
        .copied()
        .filter(|(d, _)| *d <= snapshot)
        .collect();

    let mut dsi_principal = initial_balance;
    let mut dsi_unpaid_interest = opening_unpaid_interest;
    let mut dsi_cursor = schedule_start;
    let mut dsi_bal_mod_idx = 0usize;
    let mut paid_off_date: Option<Ymd> = None;
    let mut amort_paid_off = false;
    let mut amort_forgiven_prin = 0i64;
    let mut amort_forgiven_int = 0i64;
    let mut amort_opening_int_remaining = opening_unpaid_interest;
    let mut total_installment_cash_paid_all_due = 0i64;

    if let Some(cancel_d) = cancel_date_as_of {
        // Canceled loan (#40): reverse all interest, zero principal, return all applied cash as overpayment
        for (eff, _, dep) in &indexed_deposits {
            let returned_as_of = dep
                .returned_date
                .as_ref()
                .and_then(|s| Ymd::parse(s))
                .is_some_and(|rd| snapshot >= rd);
            let applied_now = dep.active && !returned_as_of && !dep.is_adhoc_refund && *eff <= snapshot;
            let mut refunded_as_of = 0i64;
            let mut active_refunds = Vec::new();
            for r in &dep.refunds {
                if !event_known_on(&r.entered_date, as_known_on)? {
                    continue;
                }
                if Ymd::parse(&r.effective_date).is_some_and(|d| d <= snapshot) {
                    refunded_as_of = checked_add_i64(refunded_as_of, r.amount_cents, "refundedCents")?;
                    active_refunds.push(r.clone());
                }
            }
            let net_cash = (dep.amount_cents - refunded_as_of).max(0);
            if applied_now {
                total_refunded_cents = checked_add_i64(total_refunded_cents, refunded_as_of, "totalRefundedCents")?;
                total_overpayment_cents = checked_add_i64(total_overpayment_cents, net_cash, "unallocatedOverpaymentCents")?;
            }
            deposit_traces.push(DepositAllocationTrace {
                deposit_id: dep.id.clone(),
                effective_date: eff.to_iso(),
                channel: dep.channel.clone(),
                note: dep.note.clone(),
                gross_amount_cents: dep.amount_cents,
                refunded_cents: refunded_as_of,
                net_applied_cents: 0,
                excess_to_principal_cents: 0,
                unallocated_excess_cents: if applied_now { net_cash } else { 0 },
                allocated_fees_cents: 0,
                allocated_interest_cents: 0,
                allocated_principal_cents: 0,
                loan_principal_before_cents: 0,
                loan_principal_after_cents: 0,
                bills_touched: Vec::new(),
                bill_allocations: Vec::new(),
                refunds: active_refunds,
                active: dep.active && !returned_as_of,
                applied_as_of_snapshot: applied_now,
            });
        }
        dsi_principal = 0;
        dsi_unpaid_interest = 0;
        paid_off_date = Some(cancel_d);
        amort_paid_off = true;
    } else if input.billing_model == BillingModel::DailySimpleInterest {
        let mut forgive_idx = 0usize;
        let mut int_adj_idx = 0usize;
        let apply_int_adjs_up_to = |up_to: Ymd,
                                    a_idx: &mut usize,
                                    prin: &mut i64,
                                    unpaid_int: &mut i64|
         -> Result<(), String> {
            while *a_idx < parsed_int_adjs.len() && parsed_int_adjs[*a_idx].0 <= up_to {
                let (_, _, adj) = parsed_int_adjs[*a_idx];
                *a_idx += 1;
                *unpaid_int = checked_add_i64(*unpaid_int, adj.amount_cents, "dsiInterestAdjCents")?;
                if input.interest_adjustment_credit_to_principal && *unpaid_int < 0 {
                    let spill = (-*unpaid_int).min(*prin);
                    *prin -= spill;
                    *unpaid_int += spill;
                }
            }
            Ok(())
        };
        let advance_dsi_to = |target: Ymd,
                              prin: &mut i64,
                              unpaid_int: &mut i64,
                              cursor: &mut Ymd,
                              m_idx: &mut usize,
                              lines: &mut Vec<AccrualStretchLine>|
         -> Result<(), String> {
            while *m_idx < bal_mods_as_of_snapshot.len() && bal_mods_as_of_snapshot[*m_idx].0 <= target {
                let (md, amt) = bal_mods_as_of_snapshot[*m_idx];
                *m_idx += 1;
                if md > *cursor {
                    if *prin > 0 {
                        let (acc, _) = accrue_across_rates_exact(
                            *prin,
                            *cursor,
                            md,
                            base_rate_m,
                            &rate_overrides_m,
                            input.convention,
                            input.rounding_mode,
                            Some(first_due_anchor_day),
                            ppy_u32,
                            Some(lines),
                            Some("DSI accrual before balance modification"),
                        )?;
                        *unpaid_int = checked_add_i64(*unpaid_int, acc, "dsiUnpaidInterestCents")?;
                    }
                    *cursor = md;
                }
                *prin = checked_add_i64(*prin, amt, "dsiPrincipalCents")?.max(0);
                if *prin > MAX_MONETARY_CENTS {
                    return Err(format!("DSI principal exceeds {}", MAX_MONETARY_CENTS));
                }
                if *prin > 0 {
                    // Positive re-advance reopens a paid-off loan
                }
            }
            if target > *cursor {
                if *prin > 0 {
                    let (acc, _) = accrue_across_rates_exact(
                        *prin,
                        *cursor,
                        target,
                        base_rate_m,
                        &rate_overrides_m,
                        input.convention,
                        input.rounding_mode,
                        Some(first_due_anchor_day),
                        ppy_u32,
                        Some(lines),
                        Some("DSI accrual"),
                    )?;
                    *unpaid_int = checked_add_i64(*unpaid_int, acc, "dsiUnpaidInterestCents")?;
                }
                *cursor = target;
            }
            Ok(())
        };

        let apply_forgiveness_before = |cutoff: Ymd,
                                        f_idx: &mut usize,
                                        prin: &mut i64,
                                        unpaid_int: &mut i64,
                                        total_forg: &mut i64,
                                        closed: &mut Option<Ymd>,
                                        df_list: &mut [DatedFeeState],
                                        b_list: &mut [ServicingBill]|
         -> Result<(), String> {
            while *f_idx < forgive_events.len() && forgive_events[*f_idx].0 < cutoff {
                let (fd, _, fp, fi, ff, f_rem) = forgive_events[*f_idx];
                *f_idx += 1;
                if f_rem {
                    let mut rem_fees = 0i64;
                    for df in df_list.iter_mut() {
                        if df.effective_date <= fd && df.waived_date.is_none_or(|w| fd < w) {
                            let u = (df.amount_cents - df.paid_cents).max(0);
                            rem_fees = checked_add_i64(rem_fees, u, "forgivenFeesCents")?;
                            df.waived_date = Some(fd);
                        }
                    }
                    for b in b_list.iter_mut() {
                        let u = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                        rem_fees = checked_add_i64(rem_fees, u, "forgivenFeesCents")?;
                        b.scheduled_fees_cents = b.paid_fees_cents;
                    }
                    let forg_now = checked_add_i64(
                        checked_add_i64(*prin, *unpaid_int, "totalForgivenCents")?,
                        rem_fees,
                        "totalForgivenCents",
                    )?;
                    *total_forg = checked_add_i64(*total_forg, forg_now, "totalForgivenCents")?;
                    *prin = 0;
                    *unpaid_int = 0;
                    if closed.is_none() {
                        *closed = Some(fd);
                    }
                } else {
                    let df_p = fp.min(*prin);
                    let df_i = fi.min(*unpaid_int);
                    *prin -= df_p;
                    *unpaid_int -= df_i;
                    let mut rem_ff = ff;
                    let mut actual_ff = 0i64;
                    for df in df_list.iter_mut() {
                        if rem_ff <= 0 {
                            break;
                        }
                        if df.effective_date <= fd && df.waived_date.is_none_or(|w| fd < w) {
                            let u = (df.amount_cents - df.paid_cents).max(0);
                            let take = rem_ff.min(u);
                            df.amount_cents -= take;
                            rem_ff -= take;
                            actual_ff += take;
                        }
                    }
                    *total_forg = checked_add_i64(*total_forg, df_p + df_i + actual_ff, "totalForgivenCents")?;
                }
            }
            Ok(())
        };

        for (eff, _, dep) in &indexed_deposits {
            let returned_as_of = dep
                .returned_date
                .as_ref()
                .and_then(|s| Ymd::parse(s))
                .is_some_and(|rd| snapshot >= rd);
            let mut active_refunds_as_of: Vec<ServicingRefund> = Vec::new();
            let mut refunded_as_of = 0i64;
            for r in &dep.refunds {
                if !event_known_on(&r.entered_date, as_known_on)? {
                    continue;
                }
                if Ymd::parse(&r.effective_date).is_some_and(|d| d <= snapshot) {
                    refunded_as_of = checked_add_i64(refunded_as_of, r.amount_cents.max(0), "refundedCents")?;
                    active_refunds_as_of.push(r.clone());
                }
            }
            let net_cash = (dep.amount_cents - refunded_as_of).max(0);
            let applied_now = dep.active && !returned_as_of && !dep.is_adhoc_refund && *eff <= snapshot;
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
                    active: dep.active && !returned_as_of,
                    applied_as_of_snapshot: applied_now,
                });
                continue;
            }

            apply_forgiveness_before(
                *eff,
                &mut forgive_idx,
                &mut dsi_principal,
                &mut dsi_unpaid_interest,
                &mut total_forgiven_cents,
                &mut paid_off_date,
                &mut dated_fees,
                &mut bills,
            )?;

            // Early installment rule (#36): if ON_DUE_DATE and payment is an installment arriving before next unpaid due date
            let mut effective_accrual_date = *eff;
            if input.early_installments == EarlyInstallmentRule::OnDueDate && dep.apply_to.is_empty() {
                if let Some((bi, _)) = bills.iter().enumerate().find(|(_, b)| b.remaining_due_cents > 0) {
                    let next_due = bill_dates[bi].1;
                    if *eff < next_due && next_due <= snapshot && net_cash <= bills[bi].remaining_due_cents {
                        effective_accrual_date = next_due;
                    }
                }
            }

            if effective_accrual_date >= dsi_cursor {
                advance_dsi_to(
                    effective_accrual_date,
                    &mut dsi_principal,
                    &mut dsi_unpaid_interest,
                    &mut dsi_cursor,
                    &mut dsi_bal_mod_idx,
                    &mut accrual_lines,
                )?;
            }
            apply_int_adjs_up_to(
                effective_accrual_date,
                &mut int_adj_idx,
                &mut dsi_principal,
                &mut dsi_unpaid_interest,
            )?;

            let loan_prin_before = dsi_principal;
            let mut remaining = net_cash;
            let mut dep_fees = 0i64;
            let mut dep_int = 0i64;
            let mut dep_prin = 0i64;
            let mut touched: Vec<u32> = Vec::new();
            let mut bill_allocs: Vec<DepositBillAllocation> = Vec::new();

            let active_buckets: Vec<String> = if !dep.apply_to.is_empty() {
                dep.apply_to.clone()
            } else if input.allocation_strategy == AllocationStrategy::CustomOrder {
                default_waterfall.clone()
            } else {
                vec!["FEES".into(), "INTEREST".into(), "PRINCIPAL".into()]
            };
            let is_principal_only = active_buckets.len() == 1 && active_buckets[0] == "PRINCIPAL";

            for bucket in &active_buckets {
                if remaining <= 0 {
                    break;
                }
                match bucket.as_str() {
                    "FEES" => {
                        // 1. Dated fees owed on or before `eff` (oldest first, #33)
                        for df in &mut dated_fees {
                            if remaining <= 0 {
                                break;
                            }
                            if df.effective_date > *eff {
                                continue;
                            }
                            if df.waived_date.is_some_and(|wd| *eff >= wd) {
                                continue;
                            }
                            let fee_due = (df.amount_cents - df.paid_cents).max(0);
                            let pf = remaining.min(fee_due);
                            if pf > 0 {
                                remaining -= pf;
                                df.paid_cents = checked_add_i64(df.paid_cents, pf, "datedFeePaidCents")?;
                                df.paid_by.push(dep.id.clone());
                                dep_fees = checked_add_i64(dep_fees, pf, "depositFeesCents")?;
                            }
                        }
                        // 2. Per-term fees on bills
                        for b in &mut bills {
                            if remaining <= 0 {
                                break;
                            }
                            let fee_due = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                            let pf = remaining.min(fee_due);
                            if pf > 0 {
                                remaining -= pf;
                                b.paid_fees_cents = checked_add_i64(b.paid_fees_cents, pf, "paidFeesCents")?;
                                b.total_paid_cents = checked_add_i64(b.total_paid_cents, pf, "billTotalPaidCents")?;
                                b.remaining_due_cents = (b.remaining_due_cents - pf).max(0);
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
                    }
                    "INTEREST" => {
                        let int_owed = dsi_unpaid_interest.max(0);
                        let pi = remaining.min(int_owed);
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
                    _ => unreachable!("buckets validated upfront"),
                }
            }

            // Reconcile applied payment cash against scheduled bill installment obligations (#29, #31, #32, #36)
            let dep_excess_to_prin = match dep.excess_to {
                Some(DepositExcessPolicy::Principal) => true,
                Some(DepositExcessPolicy::NextBills) => false,
                None => input.convert_excess_to_principal,
            };

            let mut bill_budget = if is_principal_only {
                // Issue #36 / Loan A6: principal-only payment never satisfies an installment bill
                0i64
            } else if input.fees_count_toward_delinquency {
                checked_add_i64(dep_int, dep_prin, "dsiBillBudgetCents")?
            } else {
                // Issue #32: total payment received (including any dated fees paid) counts toward installment satisfaction;
                // per-term fees already reduced `remaining_due_cents` above, so add ONLY dated fees paid here!
                let per_term_fees_this_dep: i64 = bill_allocs.iter().map(|a| a.allocated_fees_cents).sum();
                let dated_fees_this_dep = (dep_fees - per_term_fees_this_dep).max(0);
                checked_add_i64(
                    checked_add_i64(dep_int, dep_prin, "dsiBillBudgetCents")?,
                    dated_fees_this_dep,
                    "dsiBillBudgetCents",
                )?
            };

            let paid_on = eff.to_iso();
            let bill_order: Vec<usize> = match input.allocation_strategy {
                AllocationStrategy::Lifo => {
                    // Issue #31: compare against payment date `paid_on`, NEVER `snapshot_date`
                    let mut due_now: Vec<usize> = (0..bills.len())
                        .filter(|&i| {
                            bills[i].remaining_due_cents > 0
                                && bills[i].due_date.as_str() <= paid_on.as_str()
                        })
                        .rev()
                        .collect();
                    let mut future: Vec<usize> = (0..bills.len())
                        .filter(|&i| {
                            bills[i].remaining_due_cents > 0
                                && bills[i].due_date.as_str() > paid_on.as_str()
                        })
                        .collect();
                    due_now.append(&mut future);
                    due_now
                }
                _ => bills_covered(&bills, &bill_dates, *eff, dep_excess_to_prin),
            };

            for bi in bill_order {
                if bill_budget <= 0 {
                    break;
                }
                let b = &mut bills[bi];
                if b.remaining_due_cents <= 0 {
                    continue;
                }
                let cap = bill_budget.min(b.remaining_due_cents);
                let i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                let p_rem = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                let pi = cap.min(i_rem);
                let pp = (cap - pi).min(p_rem);
                let spent = checked_add_i64(pi, pp, "dsiBillSpentCents")?;
                bill_budget -= spent;
                if spent > 0 {
                    b.paid_interest_cents = checked_add_i64(b.paid_interest_cents, pi, "paidInterestCents")?;
                    b.paid_principal_cents = checked_add_i64(b.paid_principal_cents, pp, "paidPrincipalCents")?;
                    b.total_paid_cents = checked_add_i64(b.total_paid_cents, spent, "billTotalPaidCents")?;
                    b.remaining_due_cents = (b.remaining_due_cents - spent).max(0);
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
            let excess_prin_reported = if is_principal_only {
                dep_prin
            } else if dep_excess_to_prin {
                bill_budget.min(dep_prin)
            } else {
                0
            };
            total_overpayment_cents =
                checked_add_i64(total_overpayment_cents, remaining, "unallocatedOverpaymentCents")?;

            // Track exact paid-off date for DSI
            let mut fees_still_unpaid = 0i64;
            for df in &dated_fees {
                if df.effective_date <= *eff && df.waived_date.is_none_or(|w| *eff < w) {
                    fees_still_unpaid += (df.amount_cents - df.paid_cents).max(0);
                }
            }
            for (b, &(_, due_y)) in bills.iter().zip(bill_dates.iter()) {
                if due_y <= *eff {
                    fees_still_unpaid += (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                }
            }
            if dsi_principal == 0 && dsi_unpaid_interest == 0 && fees_still_unpaid == 0 && paid_off_date.is_none() {
                paid_off_date = Some(*eff);
            }

            deposit_traces.push(DepositAllocationTrace {
                deposit_id: dep.id.clone(),
                effective_date: effective_accrual_date.to_iso(),
                channel: dep.channel.clone(),
                note: dep.note.clone(),
                gross_amount_cents: dep.amount_cents,
                refunded_cents: refunded_as_of,
                net_applied_cents: net_applied,
                excess_to_principal_cents: excess_prin_reported,
                unallocated_excess_cents: remaining,
                allocated_fees_cents: dep_fees,
                allocated_interest_cents: dep_int,
                allocated_principal_cents: dep_prin,
                loan_principal_before_cents: loan_prin_before,
                loan_principal_after_cents: dsi_principal,
                bills_touched: touched,
                bill_allocations: bill_allocs,
                refunds: active_refunds_as_of,
                active: dep.active && !returned_as_of,
                applied_as_of_snapshot: true,
            });
        }

        // Apply any remaining forgiveness events on or before snapshot (including same-day settlement like Loan A12!)
        while forgive_idx < forgive_events.len() && forgive_events[forgive_idx].0 <= snapshot {
            let (fd, _, fp, fi, ff, f_rem) = forgive_events[forgive_idx];
            forgive_idx += 1;
            if fd >= dsi_cursor {
                advance_dsi_to(
                    fd,
                    &mut dsi_principal,
                    &mut dsi_unpaid_interest,
                    &mut dsi_cursor,
                    &mut dsi_bal_mod_idx,
                    &mut accrual_lines,
                )?;
            }
            if f_rem {
                let mut rem_fees = 0i64;
                for df in &mut dated_fees {
                    if df.effective_date <= fd && df.waived_date.is_none_or(|w| fd < w) {
                        let u = (df.amount_cents - df.paid_cents).max(0);
                        rem_fees = checked_add_i64(rem_fees, u, "forgivenFeesCents")?;
                        df.waived_date = Some(fd);
                    }
                }
                for b in &mut bills {
                    let u = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                    rem_fees = checked_add_i64(rem_fees, u, "forgivenFeesCents")?;
                    b.scheduled_fees_cents = b.paid_fees_cents;
                }
                let forg_now = checked_add_i64(
                    checked_add_i64(dsi_principal, dsi_unpaid_interest, "totalForgivenCents")?,
                    rem_fees,
                    "totalForgivenCents",
                )?;
                total_forgiven_cents = checked_add_i64(total_forgiven_cents, forg_now, "totalForgivenCents")?;
                dsi_principal = 0;
                dsi_unpaid_interest = 0;
                if paid_off_date.is_none() {
                    paid_off_date = Some(fd);
                }
            } else {
                let df_p = fp.min(dsi_principal);
                let df_i = fi.min(dsi_unpaid_interest);
                dsi_principal -= df_p;
                dsi_unpaid_interest -= df_i;
                let mut rem_ff = ff;
                let mut actual_ff = 0i64;
                for df in &mut dated_fees {
                    if rem_ff <= 0 {
                        break;
                    }
                    if df.effective_date <= fd && df.waived_date.is_none_or(|w| fd < w) {
                        let u = (df.amount_cents - df.paid_cents).max(0);
                        let take = rem_ff.min(u);
                        df.amount_cents -= take;
                        rem_ff -= take;
                        actual_ff += take;
                    }
                }
                total_forgiven_cents =
                    checked_add_i64(total_forgiven_cents, df_p + df_i + actual_ff, "totalForgivenCents")?;
            }
        }

        if snapshot >= dsi_cursor {
            advance_dsi_to(
                snapshot,
                &mut dsi_principal,
                &mut dsi_unpaid_interest,
                &mut dsi_cursor,
                &mut dsi_bal_mod_idx,
                &mut accrual_lines,
            )?;
        }
        apply_int_adjs_up_to(
            snapshot,
            &mut int_adj_idx,
            &mut dsi_principal,
            &mut dsi_unpaid_interest,
        )?;
        if dsi_principal > 0 {
            paid_off_date = None;
        }
    } else if input.billing_model == BillingModel::MonthlyOnBalance {
        // MONTHLY_ON_BALANCE ("flexible amortization", #44):
        // 1. On each due date, add round(unpaid_principal * annual_rate / periods_per_year).
        // 2. Payments cover fees, then interest already added, then unpaid principal.
        // 3. Regular payment arriving within `early_window_days` before the next due date
        //    (when no earlier interest/bill is unpaid) pays that upcoming bill's full monthly interest.
        // 4. Extra principal lowers the balance on arrival day; the next bill uses the lower balance.
        // 5. Payoff between two due dates (or snapshot payoff quote) adds partial-month interest
        //    using the contract day-count convention (#37).
        // 6. Skipped bills add $0 if `WAIVED` or 1 month of interest otherwise (#34).
        let mut mob_next_bill_idx = onboarding_unpaid_count;
        let mut mob_last_assessed_date = schedule_start;
        let mut mob_forgive_idx = 0usize;
        let mut mob_int_adj_idx = 0usize;
        let mut mob_bal_mod_history: Vec<(Ymd, i64)> = Vec::new();
        let mut mob_paid_off_early = false;

        let apply_mob_int_adjs_up_to = |up_to: Ymd,
                                        a_idx: &mut usize,
                                        prin: &mut i64,
                                        unpaid_int: &mut i64|
         -> Result<(), String> {
            while *a_idx < parsed_int_adjs.len() && parsed_int_adjs[*a_idx].0 <= up_to {
                let (_, _, adj) = parsed_int_adjs[*a_idx];
                *a_idx += 1;
                *unpaid_int = checked_add_i64(*unpaid_int, adj.amount_cents, "mobInterestAdjCents")?;
                if input.interest_adjustment_credit_to_principal && *unpaid_int < 0 {
                    let spill = (-*unpaid_int).min(*prin);
                    *prin -= spill;
                    *unpaid_int += spill;
                }
            }
            Ok(())
        };

        let assess_mob_bill = |bi: usize,
                               prin: i64,
                               unpaid_int: &mut i64,
                               last_assessed: &mut Ymd,
                               lines: &mut Vec<AccrualStretchLine>|
         -> Result<(), String> {
            let due_d = bill_dates[bi].1;
            let sched_period = (bi.saturating_sub(onboarding_unpaid_count) + 1) as u32;
            let is_skipped = skipped_set.contains(&sched_period);
            let skip_rule = skip_interest_rule_by_period.get(&sched_period).copied();
            if is_skipped && skip_rule == Some(SkipInterestRule::Waived) {
                *last_assessed = due_d;
                return Ok(());
            }
            if prin > 0 {
                let rate_m = rate_overrides_m
                    .iter()
                    .rev()
                    .find(|(d, _)| *d <= due_d)
                    .map(|(_, r)| *r)
                    .unwrap_or(base_rate_m);
                let num = (prin as i128)
                    .checked_mul(rate_m as i128)
                    .ok_or_else(|| "MonthlyOnBalance interest overflow".to_string())?;
                let den = (ppy_u32 as i128) * 1_000_000i128;
                let monthly_int = i128_to_i64_checked(
                    round_rational(num, den, input.rounding_mode),
                    "mobMonthlyInterestCents",
                )?;
                *unpaid_int = checked_add_i64(*unpaid_int, monthly_int, "mobUnpaidInterestCents")?;
                let days = (*last_assessed).days_between(due_d).max(0);
                lines.push(AccrualStretchLine {
                    from_date: last_assessed.to_iso(),
                    to_date: due_d.to_iso(),
                    days,
                    principal_cents: prin,
                    annual_rate_bps: (rate_m + 50) / 100,
                    annual_rate_pct: Some((rate_m as f64) / 10_000.0),
                    convention: DayCountConvention::Thirty360,
                    interest_cents: monthly_int,
                    note: Some("Monthly-on-balance billing".into()),
                });
            }
            *last_assessed = due_d;
            Ok(())
        };

        let advance_mob_to = |target: Ymd,
                              prin: &mut i64,
                              unpaid_int: &mut i64,
                              next_bi: &mut usize,
                              last_assessed: &mut Ymd,
                              m_idx: &mut usize,
                              mod_hist: &mut Vec<(Ymd, i64)>,
                              paid_early: bool,
                              lines: &mut Vec<AccrualStretchLine>|
         -> Result<(), String> {
            loop {
                let next_mod = if *m_idx < bal_mods_as_of_snapshot.len()
                    && bal_mods_as_of_snapshot[*m_idx].0 <= target
                {
                    Some(bal_mods_as_of_snapshot[*m_idx].0)
                } else {
                    None
                };
                let next_due = if !paid_early
                    && *next_bi < bill_dates.len()
                    && bill_dates[*next_bi].1 <= target
                {
                    Some(bill_dates[*next_bi].1)
                } else {
                    None
                };
                match (next_mod, next_due) {
                    (None, None) => break,
                    (Some(md), None) => {
                        let (_, amt) = bal_mods_as_of_snapshot[*m_idx];
                        *m_idx += 1;
                        let before_p = *prin;
                        *prin = checked_add_i64(*prin, amt, "mobPrincipalCents")?.max(0);
                        if *prin > MAX_MONETARY_CENTS {
                            return Err(format!("MonthlyOnBalance principal exceeds {}", MAX_MONETARY_CENTS));
                        }
                        let actual_delta = *prin - before_p;
                        if actual_delta != 0 {
                            mod_hist.push((md, actual_delta));
                        }
                    }
                    (None, Some(_)) => {
                        let bi = *next_bi;
                        *next_bi += 1;
                        assess_mob_bill(bi, *prin, unpaid_int, last_assessed, lines)?;
                    }
                    (Some(md), Some(dd)) => {
                        if md < dd {
                            let (_, amt) = bal_mods_as_of_snapshot[*m_idx];
                            *m_idx += 1;
                            let before_p = *prin;
                            *prin = checked_add_i64(*prin, amt, "mobPrincipalCents")?.max(0);
                            if *prin > MAX_MONETARY_CENTS {
                                return Err(format!("MonthlyOnBalance principal exceeds {}", MAX_MONETARY_CENTS));
                            }
                            let actual_delta = *prin - before_p;
                            if actual_delta != 0 {
                                mod_hist.push((md, actual_delta));
                            }
                        } else {
                            let bi = *next_bi;
                            *next_bi += 1;
                            assess_mob_bill(bi, *prin, unpaid_int, last_assessed, lines)?;
                        }
                    }
                }
            }
            Ok(())
        };

        let compute_mob_partial_stub = |from_d: Ymd,
                                        to_d: Ymd,
                                        prin_at_to: i64,
                                        mod_hist: &[(Ymd, i64)],
                                        lines_opt: Option<&mut Vec<AccrualStretchLine>>,
                                        note: &str|
         -> Result<i64, String> {
            if prin_at_to <= 0 || to_d <= from_d {
                return Ok(0);
            }
            // Reconstruct any mid-stub balance modifications strictly inside (from_d, to_d]
            let mid_mods: Vec<(Ymd, i64)> = mod_hist
                .iter()
                .copied()
                .filter(|&(d, _)| d > from_d && d <= to_d)
                .collect();
            if mid_mods.is_empty() {
                let (acc, _) = accrue_across_rates_exact(
                    prin_at_to,
                    from_d,
                    to_d,
                    base_rate_m,
                    &rate_overrides_m,
                    input.convention,
                    input.rounding_mode,
                    Some(first_due_anchor_day),
                    ppy_u32,
                    lines_opt,
                    Some(note),
                )?;
                return Ok(acc);
            }
            let delta_sum: i64 = mid_mods.iter().map(|&(_, a)| a).sum();
            let mut seg_prin = (prin_at_to - delta_sum).max(0);
            let mut seg_cur = from_d;
            let mut total_stub = 0i64;
            let mut lines_mut = lines_opt;
            for (md, amt) in mid_mods {
                if md > seg_cur && seg_prin > 0 {
                    let (acc, _) = accrue_across_rates_exact(
                        seg_prin,
                        seg_cur,
                        md,
                        base_rate_m,
                        &rate_overrides_m,
                        input.convention,
                        input.rounding_mode,
                        Some(first_due_anchor_day),
                        ppy_u32,
                        lines_mut.as_deref_mut(),
                        Some(note),
                    )?;
                    total_stub = checked_add_i64(total_stub, acc, "mobPartialStubCents")?;
                }
                seg_cur = md;
                seg_prin = checked_add_i64(seg_prin, amt, "mobPartialSegPrinCents")?.max(0);
            }
            if to_d > seg_cur && seg_prin > 0 {
                let (acc, _) = accrue_across_rates_exact(
                    seg_prin,
                    seg_cur,
                    to_d,
                    base_rate_m,
                    &rate_overrides_m,
                    input.convention,
                    input.rounding_mode,
                    Some(first_due_anchor_day),
                    ppy_u32,
                    lines_mut,
                    Some(note),
                )?;
                total_stub = checked_add_i64(total_stub, acc, "mobPartialStubCents")?;
            }
            Ok(total_stub)
        };

        let apply_mob_forgiveness_before = |cutoff: Ymd,
                                            f_idx: &mut usize,
                                            prin: &mut i64,
                                            unpaid_int: &mut i64,
                                            total_forg: &mut i64,
                                            closed: &mut Option<Ymd>,
                                            paid_early: &mut bool,
                                            df_list: &mut [DatedFeeState],
                                            b_list: &mut [ServicingBill]|
         -> Result<(), String> {
            while *f_idx < forgive_events.len() && forgive_events[*f_idx].0 < cutoff {
                let (fd, _, fp, fi, ff, f_rem) = forgive_events[*f_idx];
                *f_idx += 1;
                if f_rem {
                    let mut rem_fees = 0i64;
                    for df in df_list.iter_mut() {
                        if df.effective_date <= fd && df.waived_date.is_none_or(|w| fd < w) {
                            let u = (df.amount_cents - df.paid_cents).max(0);
                            rem_fees = checked_add_i64(rem_fees, u, "forgivenFeesCents")?;
                            df.waived_date = Some(fd);
                        }
                    }
                    for b in b_list.iter_mut() {
                        let u = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                        rem_fees = checked_add_i64(rem_fees, u, "forgivenFeesCents")?;
                        b.scheduled_fees_cents = b.paid_fees_cents;
                    }
                    let forg_now = checked_add_i64(
                        checked_add_i64(*prin, *unpaid_int, "totalForgivenCents")?,
                        rem_fees,
                        "totalForgivenCents",
                    )?;
                    *total_forg = checked_add_i64(*total_forg, forg_now, "totalForgivenCents")?;
                    *prin = 0;
                    *unpaid_int = 0;
                    *paid_early = true;
                    if closed.is_none() {
                        *closed = Some(fd);
                    }
                } else {
                    let df_p = fp.min(*prin);
                    let df_i = fi.min(*unpaid_int);
                    *prin -= df_p;
                    *unpaid_int -= df_i;
                    let mut rem_ff = ff;
                    let mut actual_ff = 0i64;
                    for df in df_list.iter_mut() {
                        if rem_ff <= 0 {
                            break;
                        }
                        if df.effective_date <= fd && df.waived_date.is_none_or(|w| fd < w) {
                            let u = (df.amount_cents - df.paid_cents).max(0);
                            let take = rem_ff.min(u);
                            df.amount_cents -= take;
                            rem_ff -= take;
                            actual_ff += take;
                        }
                    }
                    *total_forg = checked_add_i64(*total_forg, df_p + df_i + actual_ff, "totalForgivenCents")?;
                }
            }
            Ok(())
        };

        for (eff, _, dep) in &indexed_deposits {
            let returned_as_of = dep
                .returned_date
                .as_ref()
                .and_then(|s| Ymd::parse(s))
                .is_some_and(|rd| snapshot >= rd);
            let mut active_refunds_as_of: Vec<ServicingRefund> = Vec::new();
            let mut refunded_as_of = 0i64;
            for r in &dep.refunds {
                if !event_known_on(&r.entered_date, as_known_on)? {
                    continue;
                }
                if Ymd::parse(&r.effective_date).is_some_and(|d| d <= snapshot) {
                    refunded_as_of = checked_add_i64(refunded_as_of, r.amount_cents.max(0), "refundedCents")?;
                    active_refunds_as_of.push(r.clone());
                }
            }
            let net_cash = (dep.amount_cents - refunded_as_of).max(0);
            let applied_now = dep.active && !returned_as_of && !dep.is_adhoc_refund && *eff <= snapshot;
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
                    active: dep.active && !returned_as_of,
                    applied_as_of_snapshot: applied_now,
                });
                continue;
            }

            apply_mob_forgiveness_before(
                *eff,
                &mut mob_forgive_idx,
                &mut dsi_principal,
                &mut dsi_unpaid_interest,
                &mut total_forgiven_cents,
                &mut paid_off_date,
                &mut mob_paid_off_early,
                &mut dated_fees,
                &mut bills,
            )?;

            advance_mob_to(
                *eff,
                &mut dsi_principal,
                &mut dsi_unpaid_interest,
                &mut mob_next_bill_idx,
                &mut mob_last_assessed_date,
                &mut dsi_bal_mod_idx,
                &mut mob_bal_mod_history,
                mob_paid_off_early,
                &mut accrual_lines,
            )?;
            apply_mob_int_adjs_up_to(
                *eff,
                &mut mob_int_adj_idx,
                &mut dsi_principal,
                &mut dsi_unpaid_interest,
            )?;

            let active_buckets: Vec<String> = if !dep.apply_to.is_empty() {
                dep.apply_to.clone()
            } else if input.allocation_strategy == AllocationStrategy::CustomOrder {
                default_waterfall.clone()
            } else {
                vec!["FEES".into(), "INTEREST".into(), "PRINCIPAL".into()]
            };
            let is_principal_only = active_buckets.len() == 1 && active_buckets[0] == "PRINCIPAL";

            // Check Rule 5 (early payoff between two due dates) vs Rule 3 (early payment window before next due date)
            if !is_principal_only && !mob_paid_off_early && dsi_principal > 0 {
                let mut fees_due_now = 0i64;
                for df in &dated_fees {
                    if df.effective_date <= *eff && df.waived_date.is_none_or(|w| *eff < w) {
                        fees_due_now = checked_add_i64(
                            fees_due_now,
                            (df.amount_cents - df.paid_cents).max(0),
                            "mobFeesDueNow",
                        )?;
                    }
                }
                for (b, &(_, due_y)) in bills.iter().zip(bill_dates.iter()) {
                    if due_y <= *eff {
                        fees_due_now = checked_add_i64(
                            fees_due_now,
                            (b.scheduled_fees_cents - b.paid_fees_cents).max(0),
                            "mobFeesDueNow",
                        )?;
                    }
                }
                let next_due_opt = if mob_next_bill_idx < bills.len() {
                    Some(bill_dates[mob_next_bill_idx].1)
                } else {
                    None
                };
                let days_early = next_due_opt.map(|nd| eff.days_between(nd)).unwrap_or(0);
                let in_early_window =
                    next_due_opt.is_some() && early_window_days > 0 && days_early > 0 && days_early <= early_window_days as i64;
                let has_more_bills_after_next = mob_next_bill_idx + 1 < bills.len();

                let mut settled_as_partial_payoff = false;
                if *eff > mob_last_assessed_date && (!in_early_window || has_more_bills_after_next) {
                    let stub_preview = compute_mob_partial_stub(
                        mob_last_assessed_date,
                        *eff,
                        dsi_principal,
                        &mob_bal_mod_history,
                        None,
                        "Monthly-on-balance partial-month payoff accrual",
                    )?;
                    let full_payoff_needed = checked_add_i64(
                        checked_add_i64(
                            checked_add_i64(fees_due_now, dsi_unpaid_interest.max(0), "mobPayoffNeed")?,
                            stub_preview,
                            "mobPayoffNeed",
                        )?,
                        dsi_principal,
                        "mobPayoffNeed",
                    )?;
                    if net_cash >= full_payoff_needed {
                        let stub = compute_mob_partial_stub(
                            mob_last_assessed_date,
                            *eff,
                            dsi_principal,
                            &mob_bal_mod_history,
                            Some(&mut accrual_lines),
                            "Monthly-on-balance partial-month payoff accrual",
                        )?;
                        dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, stub, "mobUnpaidInterestCents")?;
                        mob_last_assessed_date = *eff;
                        mob_paid_off_early = true;
                        settled_as_partial_payoff = true;
                    }
                }

                // Rule 3: regular payment arriving shortly before its due date pays that bill's interest in full
                if !settled_as_partial_payoff && in_early_window {
                    let has_unpaid_past_or_current_bill = bills
                        .iter()
                        .zip(bill_dates.iter())
                        .any(|(b, &(_, dy))| dy <= *eff && b.remaining_due_cents > 0);
                    if dsi_unpaid_interest <= 0 && !has_unpaid_past_or_current_bill {
                        let bi = mob_next_bill_idx;
                        mob_next_bill_idx += 1;
                        assess_mob_bill(
                            bi,
                            dsi_principal,
                            &mut dsi_unpaid_interest,
                            &mut mob_last_assessed_date,
                            &mut accrual_lines,
                        )?;
                    }
                }
            }

            let loan_prin_before = dsi_principal;
            let mut remaining = net_cash;
            let mut dep_fees = 0i64;
            let mut dep_int = 0i64;
            let mut dep_prin = 0i64;
            let mut touched: Vec<u32> = Vec::new();
            let mut bill_allocs: Vec<DepositBillAllocation> = Vec::new();

            for bucket in &active_buckets {
                if remaining <= 0 {
                    break;
                }
                match bucket.as_str() {
                    "FEES" => {
                        for df in &mut dated_fees {
                            if remaining <= 0 {
                                break;
                            }
                            if df.effective_date > *eff || df.waived_date.is_some_and(|wd| *eff >= wd) {
                                continue;
                            }
                            let fee_due = (df.amount_cents - df.paid_cents).max(0);
                            let pf = remaining.min(fee_due);
                            if pf > 0 {
                                remaining -= pf;
                                df.paid_cents = checked_add_i64(df.paid_cents, pf, "datedFeePaidCents")?;
                                df.paid_by.push(dep.id.clone());
                                dep_fees = checked_add_i64(dep_fees, pf, "depositFeesCents")?;
                            }
                        }
                        for b in &mut bills {
                            if remaining <= 0 {
                                break;
                            }
                            let fee_due = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                            let pf = remaining.min(fee_due);
                            if pf > 0 {
                                remaining -= pf;
                                b.paid_fees_cents = checked_add_i64(b.paid_fees_cents, pf, "paidFeesCents")?;
                                b.total_paid_cents = checked_add_i64(b.total_paid_cents, pf, "billTotalPaidCents")?;
                                b.remaining_due_cents = (b.remaining_due_cents - pf).max(0);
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
                    }
                    "INTEREST" => {
                        let int_owed = dsi_unpaid_interest.max(0);
                        let pi = remaining.min(int_owed);
                        dsi_unpaid_interest -= pi;
                        remaining -= pi;
                        dep_int = checked_add_i64(dep_int, pi, "depositInterestCents")?;
                    }
                    "PRINCIPAL" => {
                        let pp = remaining.min(dsi_principal);
                        dsi_principal -= pp;
                        remaining -= pp;
                        dep_prin = checked_add_i64(dep_prin, pp, "depositPrincipalCents")?;
                        if pp > 0 {
                            mob_bal_mod_history.push((*eff, -pp));
                        }
                    }
                    _ => unreachable!("buckets validated upfront"),
                }
            }

            let dep_excess_to_prin = match dep.excess_to {
                Some(DepositExcessPolicy::Principal) => true,
                Some(DepositExcessPolicy::NextBills) => false,
                None => input.convert_excess_to_principal,
            };

            let mut bill_budget = if is_principal_only {
                0i64
            } else if input.fees_count_toward_delinquency {
                checked_add_i64(dep_int, dep_prin, "mobBillBudgetCents")?
            } else {
                let per_term_fees_this_dep: i64 = bill_allocs.iter().map(|a| a.allocated_fees_cents).sum();
                let dated_fees_this_dep = (dep_fees - per_term_fees_this_dep).max(0);
                checked_add_i64(
                    checked_add_i64(dep_int, dep_prin, "mobBillBudgetCents")?,
                    dated_fees_this_dep,
                    "mobBillBudgetCents",
                )?
            };

            let paid_on = eff.to_iso();
            let bill_order: Vec<usize> = match input.allocation_strategy {
                AllocationStrategy::Lifo => {
                    let mut due_now: Vec<usize> = (0..bills.len())
                        .filter(|&i| {
                            bills[i].remaining_due_cents > 0
                                && bills[i].due_date.as_str() <= paid_on.as_str()
                        })
                        .rev()
                        .collect();
                    let mut future: Vec<usize> = (0..bills.len())
                        .filter(|&i| {
                            bills[i].remaining_due_cents > 0
                                && bills[i].due_date.as_str() > paid_on.as_str()
                        })
                        .collect();
                    due_now.append(&mut future);
                    due_now
                }
                _ => bills_covered(&bills, &bill_dates, *eff, dep_excess_to_prin),
            };

            for bi in bill_order {
                if bill_budget <= 0 {
                    break;
                }
                let b = &mut bills[bi];
                if b.remaining_due_cents <= 0 {
                    continue;
                }
                let cap = bill_budget.min(b.remaining_due_cents);
                let i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                let p_rem = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                let pi = cap.min(i_rem);
                let pp = (cap - pi).min(p_rem);
                let spent = checked_add_i64(pi, pp, "mobBillSpentCents")?;
                bill_budget -= spent;
                if spent > 0 {
                    b.paid_interest_cents = checked_add_i64(b.paid_interest_cents, pi, "paidInterestCents")?;
                    b.paid_principal_cents = checked_add_i64(b.paid_principal_cents, pp, "paidPrincipalCents")?;
                    b.total_paid_cents = checked_add_i64(b.total_paid_cents, spent, "billTotalPaidCents")?;
                    b.remaining_due_cents = (b.remaining_due_cents - spent).max(0);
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
            let excess_prin_reported = if is_principal_only {
                dep_prin
            } else if dep_excess_to_prin {
                bill_budget.min(dep_prin)
            } else {
                0
            };
            total_overpayment_cents =
                checked_add_i64(total_overpayment_cents, remaining, "unallocatedOverpaymentCents")?;

            let mut fees_still_unpaid = 0i64;
            for df in &dated_fees {
                if df.effective_date <= *eff && df.waived_date.is_none_or(|w| *eff < w) {
                    fees_still_unpaid += (df.amount_cents - df.paid_cents).max(0);
                }
            }
            for (b, &(_, due_y)) in bills.iter().zip(bill_dates.iter()) {
                if due_y <= *eff {
                    fees_still_unpaid += (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                }
            }
            if dsi_principal == 0 && dsi_unpaid_interest <= 0 && fees_still_unpaid == 0 && paid_off_date.is_none() {
                paid_off_date = Some(*eff);
                mob_paid_off_early = true;
            }

            deposit_traces.push(DepositAllocationTrace {
                deposit_id: dep.id.clone(),
                effective_date: eff.to_iso(),
                channel: dep.channel.clone(),
                note: dep.note.clone(),
                gross_amount_cents: dep.amount_cents,
                refunded_cents: refunded_as_of,
                net_applied_cents: net_applied,
                excess_to_principal_cents: excess_prin_reported,
                unallocated_excess_cents: remaining,
                allocated_fees_cents: dep_fees,
                allocated_interest_cents: dep_int,
                allocated_principal_cents: dep_prin,
                loan_principal_before_cents: loan_prin_before,
                loan_principal_after_cents: dsi_principal,
                bills_touched: touched,
                bill_allocations: bill_allocs,
                refunds: active_refunds_as_of,
                active: dep.active && !returned_as_of,
                applied_as_of_snapshot: true,
            });
        }

        // Remaining forgiveness events up to snapshot
        while mob_forgive_idx < forgive_events.len() && forgive_events[mob_forgive_idx].0 <= snapshot {
            let (fd, _, fp, fi, ff, f_rem) = forgive_events[mob_forgive_idx];
            mob_forgive_idx += 1;
            advance_mob_to(
                fd,
                &mut dsi_principal,
                &mut dsi_unpaid_interest,
                &mut mob_next_bill_idx,
                &mut mob_last_assessed_date,
                &mut dsi_bal_mod_idx,
                &mut mob_bal_mod_history,
                mob_paid_off_early,
                &mut accrual_lines,
            )?;
            if f_rem {
                let mut rem_fees = 0i64;
                for df in &mut dated_fees {
                    if df.effective_date <= fd && df.waived_date.is_none_or(|w| fd < w) {
                        let u = (df.amount_cents - df.paid_cents).max(0);
                        rem_fees = checked_add_i64(rem_fees, u, "forgivenFeesCents")?;
                        df.waived_date = Some(fd);
                    }
                }
                for b in &mut bills {
                    let u = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                    rem_fees = checked_add_i64(rem_fees, u, "forgivenFeesCents")?;
                    b.scheduled_fees_cents = b.paid_fees_cents;
                }
                let forg_now = checked_add_i64(
                    checked_add_i64(dsi_principal, dsi_unpaid_interest.max(0), "totalForgivenCents")?,
                    rem_fees,
                    "totalForgivenCents",
                )?;
                total_forgiven_cents = checked_add_i64(total_forgiven_cents, forg_now, "totalForgivenCents")?;
                dsi_principal = 0;
                dsi_unpaid_interest = 0;
                mob_paid_off_early = true;
                if paid_off_date.is_none() {
                    paid_off_date = Some(fd);
                }
            } else {
                let df_p = fp.min(dsi_principal);
                let df_i = fi.min(dsi_unpaid_interest.max(0));
                dsi_principal -= df_p;
                dsi_unpaid_interest -= df_i;
                let mut rem_ff = ff;
                let mut actual_ff = 0i64;
                for df in &mut dated_fees {
                    if rem_ff <= 0 {
                        break;
                    }
                    if df.effective_date <= fd && df.waived_date.is_none_or(|w| fd < w) {
                        let u = (df.amount_cents - df.paid_cents).max(0);
                        let take = rem_ff.min(u);
                        df.amount_cents -= take;
                        rem_ff -= take;
                        actual_ff += take;
                    }
                }
                total_forgiven_cents =
                    checked_add_i64(total_forgiven_cents, df_p + df_i + actual_ff, "totalForgivenCents")?;
            }
        }

        // Advance remaining due dates and balance modifications up to snapshot
        advance_mob_to(
            snapshot,
            &mut dsi_principal,
            &mut dsi_unpaid_interest,
            &mut mob_next_bill_idx,
            &mut mob_last_assessed_date,
            &mut dsi_bal_mod_idx,
            &mut mob_bal_mod_history,
            mob_paid_off_early,
            &mut accrual_lines,
        )?;
        apply_mob_int_adjs_up_to(
            snapshot,
            &mut mob_int_adj_idx,
            &mut dsi_principal,
            &mut dsi_unpaid_interest,
        )?;

        // Rule 5: Partial-month payoff accrual from last assessed due date to snapshot using contract convention (#37)
        if !mob_paid_off_early && dsi_principal > 0 && snapshot > mob_last_assessed_date {
            let stub = compute_mob_partial_stub(
                mob_last_assessed_date,
                snapshot,
                dsi_principal,
                &mob_bal_mod_history,
                Some(&mut accrual_lines),
                "Monthly-on-balance partial-month payoff accrual",
            )?;
            dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, stub, "mobPayoffStubCents")?;
        }
        if dsi_principal > 0 {
            paid_off_date = None;
        }
    } else {
        // AMORTIZED (scheduled-interest) model with:
        // - Chronological running_loan_principal across balance mods (#31)
        // - Payment-date LIFO / EQUAL_DISTRIBUTION / convertExcessToPrincipal (#29, #31)
        // - Payment-date early payoff settlement (#30)
        // - Vertical ALL_DUE_BILLS waterfall & principal-only applyTo (#36)
        // - Dated fees (#33) & forgiveness (#40)
        let mut running_loan_principal = initial_balance;
        let mut am_mod_idx = 0usize;
        let mut am_forgive_idx = 0usize;
        let mut total_paid_prin_running = 0i64;

        let apply_amort_forgive_up_to = |up_to: Ymd,
                                         strict_before: bool,
                                         f_idx: &mut usize,
                                         running_prin: &mut i64,
                                         total_paid_prin_r: i64,
                                         open_int_rem: &mut i64,
                                         forg_prin: &mut i64,
                                         forg_int: &mut i64,
                                         tot_forg: &mut i64,
                                         am_paid: &mut bool,
                                         po_date: &mut Option<Ymd>,
                                         bills_ref: &mut [ServicingBill],
                                         df_list: &mut [DatedFeeState]|
         -> Result<(), String> {
            while *f_idx < forgive_events.len()
                && (if strict_before {
                    forgive_events[*f_idx].0 < up_to
                } else {
                    forgive_events[*f_idx].0 <= up_to
                })
            {
                let (fd, _, fp, fi, ff, f_rem) = forgive_events[*f_idx];
                *f_idx += 1;
                if *am_paid {
                    continue;
                }
                if f_rem {
                    let q = compute_amortized_payoff_as_of(
                        fd,
                        schedule_start,
                        initial_balance,
                        *open_int_rem,
                        &bal_mods_as_of_snapshot,
                        total_paid_prin_r,
                        *forg_prin,
                        *forg_int,
                        bills_ref,
                        &bill_dates,
                        &deferred_carried_after,
                        df_list,
                        base_rate_m,
                        &rate_overrides_m,
                        input.convention,
                        input.rounding_mode,
                        first_due_anchor_day,
                        ppy_u32,
                        None,
                    )?;
                    *forg_prin = checked_add_i64(*forg_prin, q.effective_rem_prin, "forgivenPrincipal")?;
                    *forg_int = checked_add_i64(*forg_int, q.total_unpaid_interest, "forgivenInterest")?;
                    *tot_forg = checked_add_i64(*tot_forg, q.payoff_total, "totalForgivenCents")?;
                    *running_prin = 0;
                    *open_int_rem = 0;
                    for df in df_list.iter_mut() {
                        if df.effective_date <= fd && df.waived_date.is_none_or(|w| fd < w) {
                            df.waived_date = Some(fd);
                        }
                    }
                    for b in bills_ref.iter_mut() {
                        b.scheduled_fees_cents = b.paid_fees_cents;
                        b.remaining_due_cents = 0;
                        b.days_past_due = 0;
                        b.status = "PAID".into();
                    }
                    *am_paid = true;
                    *po_date = Some(fd);
                } else {
                    let df_p = fp.min(*running_prin);
                    *running_prin = (*running_prin - df_p).max(0);
                    *forg_prin = checked_add_i64(*forg_prin, df_p, "forgivenPrincipal")?;
                    *forg_int = checked_add_i64(*forg_int, fi, "forgivenInterest")?;
                    let mut rem_ff = ff;
                    let mut actual_ff = 0i64;
                    for df in df_list.iter_mut() {
                        if rem_ff <= 0 {
                            break;
                        }
                        if df.effective_date <= fd && df.waived_date.is_none_or(|w| fd < w) {
                            let u = (df.amount_cents - df.paid_cents).max(0);
                            let take = rem_ff.min(u);
                            df.amount_cents -= take;
                            rem_ff -= take;
                            actual_ff += take;
                        }
                    }
                    *tot_forg = checked_add_i64(*tot_forg, df_p + fi + actual_ff, "totalForgivenCents")?;
                }
            }
            Ok(())
        };

        for (eff, _, dep) in &indexed_deposits {
            // Apply any forgiveness strictly before `eff` so same-day settlements happen after the deposit
            if *eff <= snapshot {
                apply_amort_forgive_up_to(
                    *eff,
                    true,
                    &mut am_forgive_idx,
                    &mut running_loan_principal,
                    total_paid_prin_running,
                    &mut amort_opening_int_remaining,
                    &mut amort_forgiven_prin,
                    &mut amort_forgiven_int,
                    &mut total_forgiven_cents,
                    &mut amort_paid_off,
                    &mut paid_off_date,
                    &mut bills,
                    &mut dated_fees,
                )?;
            }
            let returned_as_of = dep
                .returned_date
                .as_ref()
                .and_then(|s| Ymd::parse(s))
                .is_some_and(|rd| snapshot >= rd);
            let mut active_refunds_as_of: Vec<ServicingRefund> = Vec::new();
            let mut refunded_as_of = 0i64;
            for r in &dep.refunds {
                if !event_known_on(&r.entered_date, as_known_on)? {
                    continue;
                }
                if Ymd::parse(&r.effective_date).is_some_and(|d| d <= snapshot) {
                    refunded_as_of = checked_add_i64(refunded_as_of, r.amount_cents.max(0), "refundedCents")?;
                    active_refunds_as_of.push(r.clone());
                }
            }
            let net_cash = (dep.amount_cents - refunded_as_of).max(0);
            let applied_now = dep.active && !returned_as_of && !dep.is_adhoc_refund && *eff <= snapshot;
            if applied_now {
                total_refunded_cents = checked_add_i64(total_refunded_cents, refunded_as_of, "totalRefundedCents")?;
            }

            // Advance chronological balance modifications up to `eff` (#31)
            if applied_now {
                while am_mod_idx < bal_mods_as_of_snapshot.len() && bal_mods_as_of_snapshot[am_mod_idx].0 <= *eff {
                    let (_, amt) = bal_mods_as_of_snapshot[am_mod_idx];
                    am_mod_idx += 1;
                    running_loan_principal = checked_add_i64(running_loan_principal, amt, "runningLoanPrincipalCents")?.max(0);
                    if amt > 0 && running_loan_principal > 0 {
                        amort_paid_off = false;
                        paid_off_date = None;
                    }
                }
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
                    active: dep.active && !returned_as_of,
                    applied_as_of_snapshot: applied_now,
                });
                continue;
            }

            let loan_prin_before = running_loan_principal;
            let active_buckets: Vec<String> = if !dep.apply_to.is_empty() {
                dep.apply_to.clone()
            } else if input.allocation_strategy == AllocationStrategy::CustomOrder {
                default_waterfall.clone()
            } else {
                vec!["FEES".into(), "INTEREST".into(), "PRINCIPAL".into()]
            };
            let is_principal_only = active_buckets.len() == 1 && active_buckets[0] == "PRINCIPAL";

            // Issue #30: If already paid off, any later payment is a pure overpayment!
            if amort_paid_off {
                total_overpayment_cents =
                    checked_add_i64(total_overpayment_cents, net_cash, "unallocatedOverpaymentCents")?;
                deposit_traces.push(DepositAllocationTrace {
                    deposit_id: dep.id.clone(),
                    effective_date: eff.to_iso(),
                    channel: dep.channel.clone(),
                    note: dep.note.clone(),
                    gross_amount_cents: dep.amount_cents,
                    refunded_cents: refunded_as_of,
                    net_applied_cents: 0,
                    excess_to_principal_cents: 0,
                    unallocated_excess_cents: net_cash,
                    allocated_fees_cents: 0,
                    allocated_interest_cents: 0,
                    allocated_principal_cents: 0,
                    loan_principal_before_cents: 0,
                    loan_principal_after_cents: 0,
                    bills_touched: Vec::new(),
                    bill_allocations: Vec::new(),
                    refunds: active_refunds_as_of,
                    active: dep.active && !returned_as_of,
                    applied_as_of_snapshot: true,
                });
                continue;
            }

            // Issue #30: Check payment-date payoff quote BEFORE spreading over future bills!
            let payoff_on_eff = compute_amortized_payoff_as_of(
                *eff,
                schedule_start,
                initial_balance,
                amort_opening_int_remaining,
                &bal_mods_as_of_snapshot,
                total_paid_prin_running,
                amort_forgiven_prin,
                amort_forgiven_int,
                &bills,
                &bill_dates,
                &deferred_carried_after,
                &dated_fees,
                base_rate_m,
                &rate_overrides_m,
                input.convention,
                input.rounding_mode,
                first_due_anchor_day,
                ppy_u32,
                None,
            )?;

            if !is_principal_only && payoff_on_eff.payoff_total > 0 && net_cash >= payoff_on_eff.payoff_total {
                // Settle early payoff cleanly ON `eff`: record exact quote fees, quote interest, and quote principal!
                let mut dep_fees = 0i64;
                let mut touched: Vec<u32> = Vec::new();
                let mut bill_allocs: Vec<DepositBillAllocation> = Vec::new();
                for df in &mut dated_fees {
                    if df.effective_date <= *eff && df.waived_date.is_none_or(|w| *eff < w) {
                        let u = (df.amount_cents - df.paid_cents).max(0);
                        if u > 0 {
                            df.paid_cents = checked_add_i64(df.paid_cents, u, "datedFeePaidCents")?;
                            df.paid_by.push(dep.id.clone());
                            dep_fees = checked_add_i64(dep_fees, u, "depositFeesCents")?;
                        }
                    }
                }
                for (b, &(_, due_y)) in bills.iter_mut().zip(bill_dates.iter()) {
                    if due_y <= *eff {
                        let u = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                        if u > 0 {
                            b.paid_fees_cents = checked_add_i64(b.paid_fees_cents, u, "paidFeesCents")?;
                            b.total_paid_cents = checked_add_i64(b.total_paid_cents, u, "billTotalPaidCents")?;
                            dep_fees = checked_add_i64(dep_fees, u, "depositFeesCents")?;
                            touched.push(b.bill_no);
                            bill_allocs.push(DepositBillAllocation {
                                bill_no: b.bill_no,
                                due_date: b.due_date.clone(),
                                allocated_fees_cents: u,
                                allocated_interest_cents: 0,
                                allocated_principal_cents: 0,
                                total_cents: u,
                                bill_remaining_after_cents: 0,
                            });
                        }
                    }
                }
                let dep_int = payoff_on_eff.total_unpaid_interest;
                let dep_prin = payoff_on_eff.effective_rem_prin;
                amort_opening_int_remaining = 0;
                total_paid_prin_running =
                    checked_add_i64(total_paid_prin_running, dep_prin, "totalPaidPrincipalCents")?;
                running_loan_principal = 0;
                let remaining = net_cash - payoff_on_eff.payoff_total;
                total_overpayment_cents =
                    checked_add_i64(total_overpayment_cents, remaining, "unallocatedOverpaymentCents")?;
                amort_paid_off = true;
                paid_off_date = Some(*eff);

                // Close all bills on payoff date without mutating scheduled principal
                for b in &mut bills {
                    b.remaining_due_cents = 0;
                    b.days_past_due = 0;
                    b.status = "PAID".into();
                }

                deposit_traces.push(DepositAllocationTrace {
                    deposit_id: dep.id.clone(),
                    effective_date: eff.to_iso(),
                    channel: dep.channel.clone(),
                    note: dep.note.clone(),
                    gross_amount_cents: dep.amount_cents,
                    refunded_cents: refunded_as_of,
                    net_applied_cents: payoff_on_eff.payoff_total,
                    excess_to_principal_cents: 0,
                    unallocated_excess_cents: remaining,
                    allocated_fees_cents: dep_fees,
                    allocated_interest_cents: dep_int,
                    allocated_principal_cents: dep_prin,
                    loan_principal_before_cents: loan_prin_before,
                    loan_principal_after_cents: 0,
                    bills_touched: touched,
                    bill_allocations: bill_allocs,
                    refunds: active_refunds_as_of,
                    active: dep.active && !returned_as_of,
                    applied_as_of_snapshot: true,
                });
                continue;
            }

            let mut remaining = net_cash;
            let mut dep_fees = 0i64;
            let mut dep_int = 0i64;
            let mut dep_prin = 0i64;
            let mut touched: Vec<u32> = Vec::new();
            let mut bill_allocs: Vec<DepositBillAllocation> = Vec::new();

            if is_principal_only {
                let pp = remaining.min(running_loan_principal);
                remaining -= pp;
                dep_prin = pp;
                total_paid_prin_running =
                    checked_add_i64(total_paid_prin_running, dep_prin, "totalPaidPrincipalCents")?;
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
                    net_applied_cents: dep_prin,
                    excess_to_principal_cents: dep_prin,
                    unallocated_excess_cents: remaining,
                    allocated_fees_cents: 0,
                    allocated_interest_cents: 0,
                    allocated_principal_cents: dep_prin,
                    loan_principal_before_cents: loan_prin_before,
                    loan_principal_after_cents: running_loan_principal,
                    bills_touched: Vec::new(),
                    bill_allocations: Vec::new(),
                    refunds: active_refunds_as_of,
                    active: dep.active && !returned_as_of,
                    applied_as_of_snapshot: true,
                });
                continue;
            }

            // Pay dated fees owed on or before `eff` first when FEES precedes other buckets (#33)
            let fees_first = active_buckets.first().is_some_and(|b| b == "FEES");
            let mut dated_fees_paid_before_bills = 0i64;
            if fees_first {
                for df in &mut dated_fees {
                    if remaining <= 0 {
                        break;
                    }
                    if df.effective_date <= *eff && df.waived_date.is_none_or(|w| *eff < w) {
                        let fee_due = (df.amount_cents - df.paid_cents).max(0);
                        let pf = remaining.min(fee_due);
                        if pf > 0 {
                            remaining -= pf;
                            df.paid_cents = checked_add_i64(df.paid_cents, pf, "datedFeePaidCents")?;
                            df.paid_by.push(dep.id.clone());
                            dep_fees = checked_add_i64(dep_fees, pf, "depositFeesCents")?;
                            dated_fees_paid_before_bills =
                                checked_add_i64(dated_fees_paid_before_bills, pf, "datedFeePaidCents")?;
                        }
                    }
                }
            }

            // Pay opening unpaid interest (#35) if any
            if amort_opening_int_remaining > 0 && remaining > 0 && active_buckets.iter().any(|b| b == "INTEREST") {
                let pi = remaining.min(amort_opening_int_remaining);
                amort_opening_int_remaining -= pi;
                remaining -= pi;
                dep_int = checked_add_i64(dep_int, pi, "depositInterestCents")?;
            }

            let paid_on = eff.to_iso();
            let dep_excess_to_prin = match dep.excess_to {
                Some(DepositExcessPolicy::Principal) => true,
                Some(DepositExcessPolicy::NextBills) => false,
                None => input.convert_excess_to_principal,
            };

            if input.waterfall_scope == WaterfallScope::AllDueBills {
                // Issue #36 / Loan B3: vertical processing across all bills due <= eff (or next open bill if paying early)
                let mut due_indices: Vec<usize> = (0..bills.len())
                    .filter(|&i| {
                        bills[i].remaining_due_cents > 0 && bills[i].due_date.as_str() <= paid_on.as_str()
                    })
                    .collect();
                if due_indices.is_empty() {
                    if let Some(first_unpaid) = (0..bills.len()).find(|&i| bills[i].remaining_due_cents > 0) {
                        due_indices.push(first_unpaid);
                    }
                }
                let mut per_bill_spent: HashMap<usize, (i64, i64, i64)> = HashMap::new();
                for bucket in &active_buckets {
                    if remaining <= 0 {
                        break;
                    }
                    for &bi in &due_indices {
                        if remaining <= 0 {
                            break;
                        }
                        let b = &mut bills[bi];
                        let entry = per_bill_spent.entry(bi).or_insert((0, 0, 0));
                        match bucket.as_str() {
                            "FEES" => {
                                let due = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                                let pay = remaining.min(due);
                                if pay > 0 {
                                    b.paid_fees_cents = checked_add_i64(b.paid_fees_cents, pay, "paidFeesCents")?;
                                    b.total_paid_cents = checked_add_i64(b.total_paid_cents, pay, "billTotalPaidCents")?;
                                    b.remaining_due_cents = (b.remaining_due_cents - pay).max(0);
                                    entry.0 += pay;
                                    dep_fees = checked_add_i64(dep_fees, pay, "depositFeesCents")?;
                                    remaining -= pay;
                                }
                            }
                            "INTEREST" => {
                                let due = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                                let pay = remaining.min(due);
                                if pay > 0 {
                                    b.paid_interest_cents = checked_add_i64(b.paid_interest_cents, pay, "paidInterestCents")?;
                                    b.total_paid_cents = checked_add_i64(b.total_paid_cents, pay, "billTotalPaidCents")?;
                                    b.remaining_due_cents = (b.remaining_due_cents - pay).max(0);
                                    entry.1 += pay;
                                    dep_int = checked_add_i64(dep_int, pay, "depositInterestCents")?;
                                    remaining -= pay;
                                }
                            }
                            "PRINCIPAL" => {
                                let due = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                                let cap = if input.fees_count_toward_delinquency {
                                    due
                                } else {
                                    due.min(b.remaining_due_cents)
                                };
                                let pay = remaining.min(cap);
                                if pay > 0 {
                                    b.paid_principal_cents = checked_add_i64(b.paid_principal_cents, pay, "paidPrincipalCents")?;
                                    b.total_paid_cents = checked_add_i64(b.total_paid_cents, pay, "billTotalPaidCents")?;
                                    b.remaining_due_cents = (b.remaining_due_cents - pay).max(0);
                                    entry.2 += pay;
                                    dep_prin = checked_add_i64(dep_prin, pay, "depositPrincipalCents")?;
                                    remaining -= pay;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                for &bi in &due_indices {
                    if let Some(&(pf, pi, pp)) = per_bill_spent.get(&bi) {
                        let spent = pf + pi + pp;
                        if spent > 0 {
                            let b = &mut bills[bi];
                            b.payments.push(BillPaymentSlice {
                                deposit_id: dep.id.clone(),
                                effective_date: eff.to_iso(),
                                allocated_fees_cents: pf,
                                allocated_interest_cents: pi,
                                allocated_principal_cents: pp,
                                total_cents: spent,
                            });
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
                        }
                    }
                }
                total_installment_cash_paid_all_due =
                    checked_add_i64(total_installment_cash_paid_all_due, net_cash - remaining, "instCashCents")?;
            } else {
                // Horizontal PER_BILL processing (with Issue #29 & Issue #31 payment-date cutoffs!)
                let open_indices: Vec<usize> = match input.allocation_strategy {
                    AllocationStrategy::Fifo | AllocationStrategy::CustomOrder => {
                        bills_covered(&bills, &bill_dates, *eff, dep_excess_to_prin)
                    }
                    AllocationStrategy::Lifo => {
                        // Issue #31: compare against payment date `paid_on`, NEVER `snapshot_date`
                        let mut due_now: Vec<usize> = (0..bills.len())
                            .filter(|&i| {
                                bills[i].remaining_due_cents > 0
                                    && bills[i].due_date.as_str() <= paid_on.as_str()
                            })
                            .rev()
                            .collect();
                        let mut future: Vec<usize> = (0..bills.len())
                            .filter(|&i| {
                                bills[i].remaining_due_cents > 0
                                    && bills[i].due_date.as_str() > paid_on.as_str()
                            })
                            .collect();
                        due_now.append(&mut future);
                        due_now
                    }
                    AllocationStrategy::EqualDistribution => (0..bills.len())
                        .filter(|&i| {
                            bills[i].remaining_due_cents > 0
                                && bills[i].due_date.as_str() <= paid_on.as_str()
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
                        let mut bill_cap = b.remaining_due_cents;
                        let f_rem = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                        let i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                        let p_rem = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                        let pf = budget.min(f_rem);
                        budget -= pf;
                        bill_cap = (bill_cap - pf).max(0);
                        let pi = budget.min(i_rem).min(if input.fees_count_toward_delinquency { i_rem } else { bill_cap });
                        budget -= pi;
                        bill_cap = (bill_cap - pi).max(0);
                        let pp = budget.min(p_rem).min(if input.fees_count_toward_delinquency { p_rem } else { bill_cap });
                        let spent = pf + pi + pp;
                        if spent > 0 {
                            b.paid_fees_cents += pf;
                            b.paid_interest_cents += pi;
                            b.paid_principal_cents += pp;
                            b.total_paid_cents += spent;
                            b.remaining_due_cents = (b.remaining_due_cents - spent).max(0);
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

                let sweep_indices: Vec<usize> = if input.allocation_strategy == AllocationStrategy::EqualDistribution {
                    (0..bills.len()).filter(|&i| bills[i].remaining_due_cents > 0).collect()
                } else {
                    open_indices
                };

                for &bi in &sweep_indices {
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
                    let mut bill_inst_rem = b.remaining_due_cents;
                    for bucket in &active_buckets {
                        match bucket.as_str() {
                            "FEES" => {
                                let due = (b.scheduled_fees_cents - b.paid_fees_cents - pf).max(0);
                                let pay = remaining.min(due);
                                pf += pay;
                                remaining -= pay;
                                bill_inst_rem = (bill_inst_rem - pay).max(0);
                            }
                            "INTEREST" => {
                                let due = (b.scheduled_interest_cents - b.paid_interest_cents - pi).max(0);
                                let cap = if input.fees_count_toward_delinquency { due } else { due.min(bill_inst_rem) };
                                let pay = remaining.min(cap);
                                pi += pay;
                                remaining -= pay;
                                bill_inst_rem = (bill_inst_rem - pay).max(0);
                            }
                            "PRINCIPAL" => {
                                let due = (b.scheduled_principal_cents - b.paid_principal_cents - pp).max(0);
                                let cap = if input.fees_count_toward_delinquency { due } else { due.min(bill_inst_rem) };
                                let pay = remaining.min(cap);
                                pp += pay;
                                remaining -= pay;
                                bill_inst_rem = (bill_inst_rem - pay).max(0);
                            }
                            _ => unreachable!("buckets validated upfront"),
                        }
                    }

                    let spent = checked_add_i64(checked_add_i64(pf, pi, "billSpentCents")?, pp, "billSpentCents")?;
                    if spent > 0 {
                        b.paid_fees_cents = checked_add_i64(b.paid_fees_cents, pf, "paidFeesCents")?;
                        b.paid_interest_cents = checked_add_i64(b.paid_interest_cents, pi, "paidInterestCents")?;
                        b.paid_principal_cents = checked_add_i64(b.paid_principal_cents, pp, "paidPrincipalCents")?;
                        b.total_paid_cents = checked_add_i64(b.total_paid_cents, spent, "billTotalPaidCents")?;
                        b.remaining_due_cents = (b.remaining_due_cents - spent).max(0);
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

                // Issue #32 (FTC 16 CFR § 444.4): when `feesCountTowardDelinquency == false`,
                // cash diverted to dated fees still counts toward satisfying open installment bills
                // so a borrower who pays their full scheduled installment is never marked past due.
                if !input.fees_count_toward_delinquency && dated_fees_paid_before_bills > 0 {
                    let mut fee_credit = dated_fees_paid_before_bills;
                    for &bi in &sweep_indices {
                        if fee_credit <= 0 {
                            break;
                        }
                        let b = &mut bills[bi];
                        if b.remaining_due_cents <= 0 {
                            continue;
                        }
                        let take = fee_credit.min(b.remaining_due_cents);
                        b.paid_fees_cents = checked_add_i64(b.paid_fees_cents, take, "paidFeesCents")?;
                        b.total_paid_cents = checked_add_i64(b.total_paid_cents, take, "billTotalPaidCents")?;
                        b.remaining_due_cents = (b.remaining_due_cents - take).max(0);
                        fee_credit -= take;
                    }
                }
            }

            // Optional excess-to-principal curtailment (#29)
            let mut dep_excess_prin = 0i64;
            if remaining > 0 && dep_excess_to_prin {
                let rem_prin_now = (running_loan_principal - dep_prin).max(0);
                dep_excess_prin = remaining.min(rem_prin_now);
                remaining -= dep_excess_prin;
                dep_prin = checked_add_i64(dep_prin, dep_excess_prin, "depositPrincipalCents")?;
            }

            // Pay dated fees after if FEES was not first in custom waterfall
            if !fees_first && remaining > 0 && active_buckets.iter().any(|b| b == "FEES") {
                for df in &mut dated_fees {
                    if remaining <= 0 {
                        break;
                    }
                    if df.effective_date <= *eff && df.waived_date.is_none_or(|w| *eff < w) {
                        let fee_due = (df.amount_cents - df.paid_cents).max(0);
                        let pf = remaining.min(fee_due);
                        if pf > 0 {
                            remaining -= pf;
                            df.paid_cents = checked_add_i64(df.paid_cents, pf, "datedFeePaidCents")?;
                            df.paid_by.push(dep.id.clone());
                            dep_fees = checked_add_i64(dep_fees, pf, "depositFeesCents")?;
                        }
                    }
                }
            }

            total_paid_prin_running =
                checked_add_i64(total_paid_prin_running, dep_prin, "totalPaidPrincipalCents")?;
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
                active: dep.active && !returned_as_of,
                applied_as_of_snapshot: true,
            });
        }

        // Apply any remaining balance mods up to snapshot
        while am_mod_idx < bal_mods_as_of_snapshot.len() {
            let (_, amt) = bal_mods_as_of_snapshot[am_mod_idx];
            am_mod_idx += 1;
            running_loan_principal = checked_add_i64(running_loan_principal, amt, "runningLoanPrincipalCents")?.max(0);
            if amt > 0 && running_loan_principal > 0 {
                amort_paid_off = false;
                paid_off_date = None;
            }
        }

        // Apply any remaining forgiveness events on or before snapshot
        apply_amort_forgive_up_to(
            snapshot,
            false,
            &mut am_forgive_idx,
            &mut running_loan_principal,
            total_paid_prin_running,
            &mut amort_opening_int_remaining,
            &mut amort_forgiven_prin,
            &mut amort_forgiven_int,
            &mut total_forgiven_cents,
            &mut amort_paid_off,
            &mut paid_off_date,
            &mut bills,
            &mut dated_fees,
        )?;
    }

    // Apply RE_AGE agreements (#40): reset past-due status on unpaid bills due before re-age date
    for &(re_date, _) in &re_age_events {
        for (b, &(_, due_y)) in bills.iter_mut().zip(bill_dates.iter()) {
            if due_y <= re_date && b.remaining_due_cents > 0 {
                b.remaining_due_cents = 0;
                b.days_past_due = 0;
                b.status = "PAID".into();
            }
        }
    }

    // 3. Classify bill statuses as of snapshot_date & compute highlights/payoff
    let mut max_days_past_due = 0i64;
    let mut total_past_due_cents = 0i64;
    let mut open_bill_count = 0usize;
    let mut bills_paid = 0usize;
    let mut last_satisfied_bill_no = None;
    let mut next_upcoming_due_date = None;

    if input.billing_model == BillingModel::Amortized
        && input.waterfall_scope == WaterfallScope::AllDueBills
        && !amort_paid_off
    {
        // Under ALL_DUE_BILLS (Loan B3), track installment delinquency from cumulative cash vs scheduled installments FIFO
        let mut cash_left = total_installment_cash_paid_all_due;
        for (b, &(open_ymd, due_ymd)) in bills.iter_mut().zip(bill_dates.iter()) {
            b.split_payment = b.payments.len() > 1;
            let inst_due = b.total_due_cents;
            let covered = cash_left.min(inst_due);
            cash_left -= covered;
            let inst_rem = inst_due - covered;
            if inst_rem == 0 {
                b.status = "PAID".into();
                if b.total_due_cents > 0 {
                    bills_paid += 1;
                    last_satisfied_bill_no = Some(b.bill_no);
                }
            } else if due_ymd < snapshot {
                let dpd = days_between_convention(due_ymd, snapshot, DayCountConvention::ActualActual).max(0);
                b.days_past_due = dpd;
                if dpd > max_days_past_due {
                    max_days_past_due = dpd;
                }
                total_past_due_cents =
                    checked_add_i64(total_past_due_cents, inst_rem, "totalPastDueCents")?;
                open_bill_count += 1;
                b.status = if covered > 0 { "PARTIAL".into() } else { "PAST_DUE".into() };
            } else if open_ymd <= snapshot {
                open_bill_count += 1;
                b.status = if covered > 0 { "PARTIAL".into() } else { "OPEN".into() };
                if next_upcoming_due_date.is_none() {
                    next_upcoming_due_date = Some(b.due_date.clone());
                }
            } else {
                b.status = if covered > 0 { "PARTIAL".into() } else { "UPCOMING".into() };
                if next_upcoming_due_date.is_none() {
                    next_upcoming_due_date = Some(b.due_date.clone());
                }
            }
        }
    } else {
        for (b, &(open_ymd, due_ymd)) in bills.iter_mut().zip(bill_dates.iter()) {
            b.split_payment = b.payments.len() > 1;
            if b.remaining_due_cents == 0 {
                b.status = "PAID".into();
                // Issue #29: skip empty $0 trailing bills when counting `billsPaid` and `lastSatisfiedBillNo`
                if b.total_due_cents > 0 {
                    bills_paid += 1;
                    last_satisfied_bill_no = Some(b.bill_no);
                }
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
    let mut fee_ledger: Vec<ServicingFeeRecord> = Vec::with_capacity(dated_fees.len());
    for df in &dated_fees {
        let active_now = df.effective_date <= snapshot && df.waived_date.is_none_or(|w| snapshot < w);
        let rem_u = if active_now {
            (df.amount_cents - df.paid_cents).max(0)
        } else {
            0
        };
        if df.effective_date <= snapshot {
            total_scheduled_fees_cents =
                checked_add_i64(total_scheduled_fees_cents, df.amount_cents, "totalScheduledFeesCents")?;
        }
        unpaid_fees_now = checked_add_i64(unpaid_fees_now, rem_u, "unpaidFeesCents")?;
        fee_ledger.push(ServicingFeeRecord {
            id: df.id.clone(),
            effective_date: df.effective_date.to_iso(),
            amount_cents: df.amount_cents,
            kind: df.kind,
            waived_date: df.waived_date.map(|w| w.to_iso()),
            paid_cents: df.paid_cents,
            remaining_unpaid_cents: rem_u,
            paid_by_deposit_ids: df.paid_by.clone(),
        });
    }

    let active_rate_m_at_snapshot = rate_overrides_m
        .iter()
        .rev()
        .find(|(d, _)| *d <= snapshot)
        .map(|(_, r)| *r)
        .unwrap_or(base_rate_m);

    let calc_per_diem = |prin_c: i64| -> Result<i64, String> {
        if prin_c <= 0 || active_rate_m_at_snapshot <= 0 {
            return Ok(0);
        }
        if active_rate_m_at_snapshot % 100 == 0 {
            return Ok(calculate_payoff_quote(
                prin_c,
                active_rate_m_at_snapshot / 100,
                &snapshot.to_iso(),
                &snapshot.to_iso(),
                input.convention,
                input.rounding_mode,
                0,
            )?
            .per_diem_micro_cents);
        }
        let basis = match input.convention {
            DayCountConvention::ActualActual | DayCountConvention::ThirtyActual => {
                days_in_year(snapshot.year) as i128
            }
            DayCountConvention::ActualActualIcma => {
                12 * (days_in_month(snapshot.year, snapshot.month) as i128)
            }
            DayCountConvention::Actual365 => 365,
            _ => 360,
        };
        let num = (prin_c as i128)
            .checked_mul(active_rate_m_at_snapshot as i128)
            .ok_or_else(|| "perDiemMicroCents overflow".to_string())?;
        i128_to_i64_checked(
            round_rational(num, basis, RoundingMode::RoundHalfEven),
            "perDiemMicroCents",
        )
    };

    let (
        mut remaining_principal,
        mut accrued_interest_to_snapshot_cents,
        mut payoff_quote_cents,
        mut per_diem_micro_cents,
        prepaid_overpayment_refund,
    ) = if cancel_date_as_of.is_some() {
        unpaid_fees_now = 0;
        (0, 0, 0, 0, 0)
    } else if matches!(
        input.billing_model,
        BillingModel::DailySimpleInterest | BillingModel::MonthlyOnBalance
    ) {
        let pd = calc_per_diem(dsi_principal)?;
        let eff_dsi_unpaid_int = dsi_unpaid_interest.max(0);
        let payoff_total = checked_add_i64(
            checked_add_i64(dsi_principal, eff_dsi_unpaid_int, "payoffQuoteCents")?,
            unpaid_fees_now,
            "payoffQuoteCents",
        )?;
        (dsi_principal, eff_dsi_unpaid_int, payoff_total, pd, 0i64)
    } else if amort_paid_off {
        unpaid_fees_now = 0;
        (0, 0, 0, 0, 0)
    } else {
        let q = compute_amortized_payoff_as_of(
            snapshot,
            schedule_start,
            initial_balance,
            amort_opening_int_remaining,
            &bal_mods_as_of_snapshot,
            total_paid_principal,
            amort_forgiven_prin,
            amort_forgiven_int,
            &bills,
            &bill_dates,
            &deferred_carried_after,
            &dated_fees,
            base_rate_m,
            &rate_overrides_m,
            input.convention,
            input.rounding_mode,
            first_due_anchor_day,
            ppy_u32,
            Some(&mut accrual_lines),
        )?;
        let pd = calc_per_diem(q.effective_rem_prin)?;
        let adj_unpaid_int = checked_add_i64(
            q.total_unpaid_interest,
            total_interest_adjustments_cents,
            "amortAdjustedInterestCents",
        )?
        .max(0);
        let adj_payoff_total = checked_add_i64(
            checked_add_i64(q.effective_rem_prin, adj_unpaid_int, "payoffQuoteCents")?,
            unpaid_fees_now,
            "payoffQuoteCents",
        )?;
        (
            q.effective_rem_prin,
            adj_unpaid_int,
            adj_payoff_total,
            pd,
            q.prepaid_overpayment,
        )
    };

    total_overpayment_cents = checked_add_i64(
        total_overpayment_cents,
        prepaid_overpayment_refund,
        "unallocatedOverpaymentCents",
    )?;

    // Issue #36 (item 4): Small-balance write-off at maturity when payoff <= smallBalanceCents
    let mut written_off_small_balance_cents = 0i64;
    if input.small_balance_cents > 0 && payoff_quote_cents > 0 && payoff_quote_cents <= input.small_balance_cents {
        if let Some(&(_, last_due)) = bill_dates.last() {
            if last_due <= snapshot {
                written_off_small_balance_cents = payoff_quote_cents;
                remaining_principal = 0;
                accrued_interest_to_snapshot_cents = 0;
                unpaid_fees_now = 0;
                payoff_quote_cents = 0;
                per_diem_micro_cents = 0;
                if paid_off_date.is_none() {
                    paid_off_date = Some(last_due);
                }
            }
        }
    }

    let is_paid_in_full = if cancel_date_as_of.is_some() || amort_paid_off || written_off_small_balance_cents > 0 {
        true
    } else if matches!(
        input.billing_model,
        BillingModel::DailySimpleInterest | BillingModel::MonthlyOnBalance
    ) {
        remaining_principal == 0 && accrued_interest_to_snapshot_cents == 0 && unpaid_fees_now == 0
    } else {
        payoff_quote_cents == 0 && unpaid_fees_now == 0
    };

    if is_paid_in_full {
        for b in &mut bills {
            if b.remaining_due_cents > 0 || b.days_past_due > 0 || b.status != "PAID" {
                b.remaining_due_cents = 0;
                b.days_past_due = 0;
                b.status = "PAID".into();
            }
        }
        bills_paid = bills.iter().filter(|b| b.total_due_cents > 0).count();
        open_bill_count = 0;
        total_past_due_cents = 0;
        max_days_past_due = 0;
        last_satisfied_bill_no = bills.iter().rev().find(|b| b.total_due_cents > 0).map(|b| b.bill_no);
        next_upcoming_due_date = None;
    } else if matches!(
        input.billing_model,
        BillingModel::DailySimpleInterest | BillingModel::MonthlyOnBalance
    ) {
        // Issue #15 Case 1: At or past maturity, let the final bill carry any remaining DSI shortfall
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
                let mat_payoff_ex_fees = (payoff_quote_cents - unpaid_fees_now).max(0);
                let extra_total = (mat_payoff_ex_fees - sum_unpaid_bill_total).max(0);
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
                                .find(|b| b.remaining_due_cents == 0 && b.total_due_cents > 0)
                                .map(|b| b.bill_no);
                        }
                    }
                }
            }
        }
    }

    // Build closing handoff snapshot in the exact `ServicingOpeningState` shape (#35)
    let closing_unpaid_bills: Vec<ServicingOpeningUnpaidBill> = if is_paid_in_full {
        Vec::new()
    } else {
        bills
            .iter()
            .zip(bill_dates.iter())
            .filter(|(b, &(_, d))| b.remaining_due_cents > 0 && d <= snapshot)
            .map(|(b, _)| ServicingOpeningUnpaidBill {
                due_date: b.due_date.clone(),
                remaining_cents: b.remaining_due_cents,
            })
            .collect()
    };
    let future_bills: Vec<&ServicingBill> = bills
        .iter()
        .zip(bill_dates.iter())
        .filter(|(_, &(_, d))| d > snapshot)
        .map(|(b, _)| b)
        .collect();
    let closing_next_due = future_bills
        .first()
        .map(|b| b.due_date.clone())
        .or_else(|| bills.last().map(|b| b.due_date.clone()))
        .unwrap_or_else(|| snapshot.to_iso());
    let closing_snapshot = ServicingOpeningState {
        as_of: snapshot.to_iso(),
        principal_cents: remaining_principal,
        unpaid_interest_cents: accrued_interest_to_snapshot_cents,
        unpaid_fees_cents: unpaid_fees_now,
        unpaid_bills: closing_unpaid_bills,
        next_due_date: closing_next_due,
        payments_left: if is_paid_in_full {
            0
        } else {
            future_bills.len().max(1) as u32
        },
    };

    let highlights = ServicingHighlights {
        billing_model: input.billing_model,
        allocation_strategy: input.allocation_strategy,
        is_paid_in_full,
        paid_off_date: paid_off_date.map(|d| d.to_iso()),
        is_past_due: max_days_past_due > 0 && !is_paid_in_full,
        days_past_due: if is_paid_in_full { 0 } else { max_days_past_due },
        has_open_bills: open_bill_count > 0 && !is_paid_in_full,
        open_bill_count: if is_paid_in_full { 0 } else { open_bill_count },
        has_overpayment: total_overpayment_cents > 0,
        overpayment_cents: total_overpayment_cents,
        has_rate_overrides: !input.rate_overrides.is_empty()
            || input.changes.iter().any(|c| matches!(c, ServicingChange::Rate { .. })),
        has_payment_overrides: !input.payment_overrides.is_empty()
            || input.changes.iter().any(|c| matches!(c, ServicingChange::Payment { .. })),
        has_balance_modifications: !input.balance_modifications.is_empty(),
        has_term_extension: input.term_extension_months > 0
            || input.changes.iter().any(|c| matches!(c, ServicingChange::Term { .. })),
        has_fees: !input.per_term_fees.is_empty() || !input.fees.is_empty() || input.origination_fee_cents > 0,
        has_refunds: total_refunded_cents > 0,
        payment_frequency: input.payment_frequency,
        has_interest_only: input.interest_only_periods > 0,
        has_balloon: balloon_cents > 0,
        has_skipped_periods: !skipped_set.is_empty(),
        has_due_date_overrides: !input.due_date_overrides.is_empty()
            || input.changes.iter().any(|c| matches!(c, ServicingChange::DueDate { .. })),
        has_pre_bill_days: input.pre_bill_days > 0,
        accrual_suspended: accrual_suspended_as_of_snapshot,
        is_canceled: cancel_date_as_of.is_some(),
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
        unpaid_fees_cents: unpaid_fees_now,
        total_interest_adjustments_cents,
        total_refunded_cents,
        total_forgiven_cents,
        written_off_small_balance_cents,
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
        - **Contract Terms:** {} principal · {:.3}% initial note rate · {} periods (+{} extension) · `{:?}` / `{:?}`\n\
        - **Allocation Strategy:** `{:?}` · **Day-Count:** `{:?}` · **Rounding:** `{:?}`\n\
        - **TILA Disclosure:** APR **{:.2}%** · Amount Financed **{}** · Finance Charge **{}** · Total of Payments **{}**\n\
        - **Current Status:** Remaining Principal **{}** · Bills Paid **{}/{}** · Past Due **{} ({}d)** · Unpaid Fees **{}** · Payoff Quote **{}**\n",
        input.name,
        input.id,
        input.snapshot_date,
        fmt_usd(input.principal_cents),
        (base_rate_m as f64) / 10_000.0,
        input.term_months,
        input.term_extension_months,
        input.billing_model,
        input.payment_frequency,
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
        fmt_usd(summary.unpaid_fees_cents),
        fmt_usd(summary.payoff_quote_cents),
    );

    Ok(ServicingEvaluationReport {
        core_version: env!("CARGO_PKG_VERSION").to_string(),
        loan_id: input.id.clone(),
        loan_name: input.name.clone(),
        snapshot_date: input.snapshot_date.clone(),
        highlights,
        summary,
        tila,
        bills,
        deposit_traces,
        fee_ledger,
        interest_adjustments: interest_adjustment_records,
        accrual_lines,
        closing_snapshot,
        markdown_explanation,
    })
}

/// Generate an exact day-by-day payoff letter schedule from `from_iso` through `through_iso` (#40).
/// Avoids rounded per-diem drift by computing exact daily payoffs across every calendar day in range (max 366 days).
pub fn generate_payoff_schedule(
    input: &ServicingLoanInput,
    from_iso: &str,
    through_iso: &str,
) -> Result<PayoffScheduleReport, String> {
    let from = Ymd::parse(from_iso).ok_or_else(|| format!("Invalid fromDate: {}", from_iso))?;
    let through = Ymd::parse(through_iso).ok_or_else(|| format!("Invalid throughDate: {}", through_iso))?;
    if through < from {
        return Err("throughDate must be on or after fromDate".into());
    }
    let span = from.days_between(through);
    if span > 366 {
        return Err("Payoff schedule span cannot exceed 366 days".into());
    }
    let mut days = Vec::with_capacity((span + 1) as usize);
    for offset in 0..=span {
        let d = from.add_days(offset);
        let mut cloned = input.clone();
        cloned.snapshot_date = d.to_iso();
        let rep = evaluate_servicing_loan(&cloned)?;
        days.push(PayoffScheduleDay {
            date: d.to_iso(),
            remaining_principal_cents: rep.summary.remaining_principal_cents,
            accrued_interest_cents: rep.summary.accrued_interest_to_snapshot_cents,
            unpaid_fees_cents: rep.summary.unpaid_fees_cents,
            payoff_quote_cents: rep.summary.payoff_quote_cents,
        });
    }
    Ok(PayoffScheduleReport {
        core_version: env!("CARGO_PKG_VERSION").to_string(),
        loan_id: input.id.clone(),
        from_date: from.to_iso(),
        through_date: through.to_iso(),
        days,
    })
}

/// Evaluate a batch of servicing loans in one call, returning per-loan `OK` / `ERROR` items without aborting (#40).
pub fn evaluate_servicing_portfolio(inputs: &[ServicingLoanInput]) -> ServicingPortfolioReport {
    let mut items = Vec::with_capacity(inputs.len());
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    for inp in inputs {
        match evaluate_servicing_loan(inp) {
            Ok(rep) => {
                succeeded += 1;
                items.push(ServicingPortfolioItem::Ok {
                    loan_id: inp.id.clone(),
                    report: Box::new(rep),
                });
            }
            Err(e) => {
                failed += 1;
                items.push(ServicingPortfolioItem::Error {
                    loan_id: inp.id.clone(),
                    error: e,
                });
            }
        }
    }
    ServicingPortfolioReport {
        core_version: env!("CARGO_PKG_VERSION").to_string(),
        total_loans: inputs.len(),
        succeeded,
        failed,
        items,
    }
}
