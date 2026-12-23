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
use crate::dsi::{
    accrue_across_rates_and_anchors, accrue_across_rates_and_anchors_with_carry,
    accrue_across_rates_exact, accrue_within_billing_period, AccrualStretchLine, DsiExactCarry,
    DsiInterestRoundingRule, WithinBillingPeriodAccrual,
};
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

/// Single partial-month rule value (`WHOLE` or `BY_DAYS`, #56, #77).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PartialMonthMode {
    #[default]
    Whole,
    ByDays,
}

/// How partial or changed months are priced in `MONTHLY_ON_BALANCE` (#56, #77).
///
/// Accepts either a single string (`"WHOLE"` / `"BY_DAYS"`, applying to both odd period lengths
/// and mid-month extra principal) OR an object `{ periodLength?: "WHOLE" | "BY_DAYS", extraPrincipal?: "WHOLE" | "BY_DAYS" }`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PartialMonthRule {
    /// Charge full monthly bills on the balance at due date (default).
    #[default]
    Whole,
    /// Split any month with a rate change, mid-month extra principal, or non-standard length by `convention`.
    ByDays,
    /// Separate rules for odd period length (long/short first period or moved due date) vs mid-month extra principal (#77).
    Separate {
        period_length: PartialMonthMode,
        extra_principal: PartialMonthMode,
    },
}

impl PartialMonthRule {
    pub fn period_length_mode(self) -> PartialMonthMode {
        match self {
            PartialMonthRule::Whole => PartialMonthMode::Whole,
            PartialMonthRule::ByDays => PartialMonthMode::ByDays,
            PartialMonthRule::Separate { period_length, .. } => period_length,
        }
    }

    pub fn extra_principal_mode(self) -> PartialMonthMode {
        match self {
            PartialMonthRule::Whole => PartialMonthMode::Whole,
            PartialMonthRule::ByDays => PartialMonthMode::ByDays,
            PartialMonthRule::Separate { extra_principal, .. } => extra_principal,
        }
    }

    pub fn period_length_is_by_days(self) -> bool {
        self.period_length_mode() == PartialMonthMode::ByDays
    }

    pub fn extra_principal_is_by_days(self) -> bool {
        self.extra_principal_mode() == PartialMonthMode::ByDays
    }
}

impl Serialize for PartialMonthRule {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        match *self {
            PartialMonthRule::Whole => serializer.serialize_str("WHOLE"),
            PartialMonthRule::ByDays => serializer.serialize_str("BY_DAYS"),
            PartialMonthRule::Separate {
                period_length,
                extra_principal,
            } => {
                if period_length == extra_principal {
                    match period_length {
                        PartialMonthMode::Whole => serializer.serialize_str("WHOLE"),
                        PartialMonthMode::ByDays => serializer.serialize_str("BY_DAYS"),
                    }
                } else {
                    let mut map = serializer.serialize_map(Some(2))?;
                    map.serialize_entry("periodLength", &period_length)?;
                    map.serialize_entry("extraPrincipal", &extra_principal)?;
                    map.end()
                }
            }
        }
    }
}

impl<'de> Deserialize<'de> for PartialMonthRule {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct SeparateObj {
            #[serde(default)]
            period_length: PartialMonthMode,
            #[serde(default)]
            extra_principal: PartialMonthMode,
        }

        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Helper {
            Single(PartialMonthMode),
            Obj(SeparateObj),
        }

        match Helper::deserialize(deserializer)? {
            Helper::Single(PartialMonthMode::Whole) => Ok(PartialMonthRule::Whole),
            Helper::Single(PartialMonthMode::ByDays) => Ok(PartialMonthRule::ByDays),
            Helper::Obj(o) => match (o.period_length, o.extra_principal) {
                (PartialMonthMode::Whole, PartialMonthMode::Whole) => Ok(PartialMonthRule::Whole),
                (PartialMonthMode::ByDays, PartialMonthMode::ByDays) => Ok(PartialMonthRule::ByDays),
                (period_length, extra_principal) => Ok(PartialMonthRule::Separate {
                    period_length,
                    extra_principal,
                }),
            },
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
        /// Optional intended monthly due day (1..=31) when moving to a short month end such as Feb 28 (#78).
        #[serde(default)]
        due_day: Option<u8>,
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

/// Past-due bill carried in when onboarding a loan partway through (#35, #68, #69).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingOpeningUnpaidBill {
    pub due_date: String,
    pub remaining_cents: i64,
    /// Optional unpaid scheduled principal portion of this past-due bill (#68/#69).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_principal_cents: Option<i64>,
    /// Optional unpaid scheduled interest portion of this past-due bill (#69).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_interest_cents: Option<i64>,
}

/// Mid-life onboarding state (and closing handoff snapshot emitted on every report, #35, #52, #57, #69).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingOpeningState {
    pub as_of: String,
    pub principal_cents: i64,
    /// Billed unpaid interest (or negative interest credit carried forward, #52/#57). Defaults to 0 when omitted.
    #[serde(default)]
    pub unpaid_interest_cents: i64,
    /// Unbilled stub interest accrued since the last due date (kept separate from billed `unpaidInterestCents`, #52).
    #[serde(default)]
    pub accrued_since_due_date_cents: i64,
    /// Optional date through which billed/scheduled interest was last charged (e.g. last due date, #52).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interest_charged_through: Option<String>,
    /// Optional cash already paid ahead toward `nextDueDate` when partially paid before handoff (#52).
    #[serde(default)]
    pub paid_ahead_cents: i64,
    #[serde(default)]
    pub unpaid_fees_cents: i64,
    #[serde(default)]
    pub unpaid_bills: Vec<ServicingOpeningUnpaidBill>,
    /// Next upcoming scheduled due date (empty when `paymentsLeft == 0`, #69 Case 4).
    #[serde(default)]
    pub next_due_date: String,
    pub payments_left: u32,
    /// Optional active contract interest rate percentage on `asOf` (#69 Case 5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_annual_rate_pct: Option<f64>,
    /// Optional underlying permanent contract rate percentage when a temporary rate is active on `asOf` (#69 Case 5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permanent_annual_rate_pct: Option<f64>,
    /// Optional expiry date (`YYYY-MM-DD`) of a temporary rate active on `asOf` (#69 Case 5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temporary_rate_until: Option<String>,
    /// Whether interest accrual is suspended on `asOf` (#69 Case 6).
    #[serde(default)]
    pub accrual_suspended: bool,
    /// Optional monthly due day (1..=31) preserved across short months such as Feb 28 (#69 Case 7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_day: Option<u8>,
    /// Optional start date of the current billing period for `ACTUAL_ACTUAL_ICMA` (#69 Case 7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_period_start: Option<String>,
    /// Optional active anchor day for the current billing period (e.g. transition period after a due-date move, #69 Case 7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_period_anchor_day: Option<u8>,
    /// Optional scheduled balance on `asOf` for `AMORTIZED` loans so future scheduled interest stays on the contract schedule (#69 Case 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_principal_cents: Option<i64>,
    /// Optional exact rational numerator of unrounded accrued interest carried across a mid-period DSI handoff (#76).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accrual_carry_exact_num: Option<String>,
    /// Optional exact rational denominator of unrounded accrued interest carried across a mid-period DSI handoff (#76).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accrual_carry_exact_den: Option<String>,
    /// Already-booked integer cents corresponding to `accrualCarryExactNum / accrualCarryExactDen` (#76).
    #[serde(default)]
    pub accrual_carry_booked_cents: i64,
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
    /// Optional per-payment override of `earlyPaymentWindowDays` for `MONTHLY_ON_BALANCE` (#56).
    #[serde(default)]
    pub early_payment_window_days: Option<u32>,
    /// Optional per-payment override of the `MONTHLY_ON_BALANCE` extra-principal partial-month rule (`WHOLE` | `BY_DAYS`, #77).
    #[serde(default)]
    pub extra_principal_rule: Option<PartialMonthMode>,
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
            early_payment_window_days: None,
            extra_principal_rule: None,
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
    /// For `MONTHLY_ON_BALANCE` (#56): rule for months with mid-month extra principal or non-standard length (`WHOLE` default or `BY_DAYS`).
    #[serde(default)]
    pub partial_months: PartialMonthRule,
    /// For `MONTHLY_ON_BALANCE` (#56): when true, paying off before a due date whose full month was already paid early credits back unused days.
    #[serde(default)]
    pub credit_unused_days_on_payoff: bool,
    /// For `DAILY_SIMPLE_INTEREST` (#62): round accrued interest at each payment (`PER_PAYMENT`, default) or accumulate exact rational interest within each real billing period (`WITHIN_BILLING_PERIOD`).
    #[serde(default)]
    pub interest_rounding_rule: DsiInterestRoundingRule,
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
            partial_months: PartialMonthRule::Whole,
            credit_unused_days_on_payoff: false,
            interest_rounding_rule: DsiInterestRoundingRule::PerPayment,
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
    /// Set when `earlyInstallments == ON_DUE_DATE` holds an early payment until its due date (`nextDue > snapshotDate`, #60).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_until_due_date: Option<String>,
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
    /// Projected final payoff date assuming remaining scheduled payments are made on time (#60).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projected_payoff_date: Option<String>,
    /// Projected final payment amount in cents on `projectedPayoffDate` (#60).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projected_final_payment_cents: Option<i64>,
    /// Projected number of future scheduled payments required to pay off the remaining balance (#60).
    #[serde(default)]
    pub projected_remaining_payments: u32,
    /// Unused-day interest credit under `MONTHLY_ON_BALANCE` with `creditUnusedDaysOnPayoff: true` (#74).
    #[serde(default)]
    pub unused_interest_credit_cents: i64,
    /// Total early installment cash held unapplied until its due date under `earlyInstallments: 'ON_DUE_DATE'` (#75).
    #[serde(default)]
    pub held_early_payments_cents: i64,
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
    opening_charged_through: Option<Ymd>,
    opening_principal: i64,
    opening_unpaid_interest: i64,
    bal_mods: &[(Ymd, i64)],
    total_paid_principal: i64,
    forgiven_principal: i64,
    unapplied_interest_credit: i64,
    bills: &[ServicingBill],
    bill_dates: &[(Ymd, Ymd)],
    deferred_carried_after: &[i64],
    dated_fees: &[DatedFeeState],
    base_rate_m: i64,
    rate_overrides_m: &[(Ymd, i64)],
    conv: DayCountConvention,
    mode: RoundingMode,
    anchor_day: u8,
    anchor_schedule: &[(Ymd, u8)],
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
    let mut future_prepaid_principal = 0i64;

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
            if b.paid_interest_cents > 0 {
                future_prepaid_principal = checked_add_i64(
                    future_prepaid_principal,
                    b.paid_principal_cents,
                    "futurePrepaidPrincipalCents",
                )?;
            }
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

    let accrual_anchor = last_billed_idx
        .map(|i| bill_dates[i].1)
        .unwrap_or_else(|| opening_charged_through.unwrap_or(start));
    // Issue #76: If a future scheduled bill was already paid early, stub interest since `accrual_anchor`
    // must accrue on the pre-early-bill balance (`rem_prin + future_prepaid_principal`) so paying early
    // reduces payoff by exactly the payment amount (never more).
    let stub_basis_prin = checked_add_i64(rem_prin, future_prepaid_principal, "amortStubBasisPrin")?;
    let (stub_gross, excess_future_prepaid) = if as_of > accrual_anchor && stub_basis_prin > 0 {
        let (sg, _) = accrue_across_rates_and_anchors(
            stub_basis_prin,
            accrual_anchor,
            as_of,
            base_rate_m,
            rate_overrides_m,
            conv,
            mode,
            Some(anchor_day),
            anchor_schedule,
            periods_per_year,
            trace,
            Some("Amortized stub accrual"),
        )?;
        let offset = sg.min(remaining_future_prepaid);
        (sg - offset, remaining_future_prepaid - offset)
    } else {
        (0, remaining_future_prepaid)
    };

    let effective_rem_prin = (rem_prin - excess_future_prepaid).max(0);
    let prepaid_overpayment = (excess_future_prepaid - rem_prin).max(0);
    let raw_total_unpaid_interest =
        checked_add_i64(unpaid_billed_interest, stub_gross, "accruedInterestToSnapshotCents")?;
    let total_unpaid_interest =
        checked_sub_i64(raw_total_unpaid_interest, unapplied_interest_credit, "accruedInterestToSnapshotCents")?
            .max(0);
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

/// Order-independent two-list rate & accrual-suspension timeline (#65, #69).
/// Keeps contract rates (permanent + bounded temporary rates) completely separate from
/// accrual suspension (`ACCRUAL_SUSPEND` / `ACCRUAL_RESUME`) so overlapping events never undo each other.
#[derive(Clone, Debug)]
pub(crate) struct EffectiveRateTimeline {
    pub base_rate_m: i64,
    /// Permanent rate entries: `(effective_date, rate_m, is_explicit, rule)`.
    pub permanent: Vec<(Ymd, i64, bool, RateChangePaymentRule)>,
    /// Temporary rate entries: `(effective_date, until_date, rate_m, rule)`.
    pub temporary: Vec<(Ymd, Ymd, i64, RateChangePaymentRule)>,
    /// Suspension transitions: `(effective_date, is_explicit, suspended)`.
    pub suspensions: Vec<(Ymd, bool, bool)>,
    /// Flattened effective-rate step schedule `[(date, effective_rate_m)]` with zero redundant entries.
    pub effective_schedule: Vec<(Ymd, i64)>,
}

impl EffectiveRateTimeline {
    /// Active permanent contract rate on date `d` (ignoring temporary rates and suspension).
    pub(crate) fn permanent_rate_at(&self, d: Ymd) -> (Option<Ymd>, i64, RateChangePaymentRule) {
        let mut best: Option<(Ymd, bool, i64, RateChangePaymentRule)> = None;
        for &(eff, rm, explicit, rule) in &self.permanent {
            if eff <= d {
                match best {
                    None => best = Some((eff, explicit, rm, rule)),
                    Some((be, bex, _, _)) => {
                        if (eff, explicit) >= (be, bex) {
                            best = Some((eff, explicit, rm, rule));
                        }
                    }
                }
            }
        }
        match best {
            Some((eff, _, rm, rule)) => (Some(eff), rm, rule),
            None => (None, self.base_rate_m, RateChangePaymentRule::Keep),
        }
    }

    /// Active contract rate on date `d` (resolving permanent vs overlapping temporary rates, ignoring suspension).
    /// Returns `(rate_m, active_temp_until, payment_rule, rate_effective_date)`.
    /// When a temporary and permanent rate overlap, the later `effectiveDate` wins (permanent wins same-day tie).
    pub(crate) fn contract_rate_at(
        &self,
        d: Ymd,
    ) -> (i64, Option<Ymd>, RateChangePaymentRule, Option<Ymd>) {
        let (perm_eff, perm_rate, perm_rule) = self.permanent_rate_at(d);
        let mut best_temp: Option<(Ymd, Ymd, i64, RateChangePaymentRule)> = None;
        for &(eff, until, rm, rule) in &self.temporary {
            if eff <= d && d < until {
                match best_temp {
                    None => best_temp = Some((eff, until, rm, rule)),
                    Some((be, _, _, _)) => {
                        if eff >= be {
                            best_temp = Some((eff, until, rm, rule));
                        }
                    }
                }
            }
        }
        match (perm_eff, best_temp) {
            (Some(pe), Some((te, tu, tr, trule))) => {
                if te > pe {
                    (tr, Some(tu), trule, Some(te))
                } else {
                    (perm_rate, None, perm_rule, Some(pe))
                }
            }
            (None, Some((te, tu, tr, trule))) => (tr, Some(tu), trule, Some(te)),
            (pe_opt, None) => (perm_rate, None, perm_rule, pe_opt),
        }
    }

    /// True iff accrual is suspended on date `d`. Order-independent across `changes`.
    pub(crate) fn is_suspended_at(&self, d: Ymd) -> bool {
        let mut best: Option<(Ymd, bool, bool)> = None;
        for &(eff, explicit, susp) in &self.suspensions {
            if eff <= d {
                match best {
                    None => best = Some((eff, explicit, susp)),
                    Some((be, bex, bs)) => {
                        if (eff, explicit) > (be, bex)
                            || ((eff, explicit) == (be, bex) && susp && !bs)
                        {
                            best = Some((eff, explicit, susp));
                        }
                    }
                }
            }
        }
        best.map(|(_, _, s)| s).unwrap_or(false)
    }

    /// Effective rate on date `d`: `0` if accrual is suspended, otherwise `contract_rate_at(d)`.
    pub(crate) fn effective_rate_at(&self, d: Ymd) -> i64 {
        if self.is_suspended_at(d) {
            0
        } else {
            self.contract_rate_at(d).0
        }
    }
}

/// Build an order-independent `EffectiveRateTimeline` from loan terms, optional `opening`,
/// `rate_overrides`, and dated `changes` (#65, #69).
pub(crate) fn build_effective_rate_timeline(
    input: &ServicingLoanInput,
    base_rate_m: i64,
    as_known_on: Option<Ymd>,
    clamp_rate_m: &dyn Fn(i64) -> i64,
) -> Result<EffectiveRateTimeline, String> {
    let mut eff_base_rate_m = base_rate_m;
    let mut permanent: Vec<(Ymd, i64, bool, RateChangePaymentRule)> = Vec::new();
    let mut temporary: Vec<(Ymd, Ymd, i64, RateChangePaymentRule)> = Vec::new();
    let mut suspensions: Vec<(Ymd, bool, bool)> = Vec::new();

    if let Some(op) = &input.opening {
        let op_as_of = Ymd::parse(&op.as_of)
            .ok_or_else(|| format!("Invalid opening.asOf: {}", op.as_of))?;
        if let Some(p_pct) = op.permanent_annual_rate_pct {
            eff_base_rate_m = clamp_rate_m(resolve_rate_millionths(0, Some(p_pct))?);
        } else if op.temporary_rate_until.is_none() {
            if let Some(c_pct) = op.current_annual_rate_pct {
                eff_base_rate_m = clamp_rate_m(resolve_rate_millionths(0, Some(c_pct))?);
            }
        }
        if let (Some(u_str), Some(c_pct)) = (&op.temporary_rate_until, op.current_annual_rate_pct) {
            if !u_str.trim().is_empty() {
                let ud = Ymd::parse(u_str)
                    .ok_or_else(|| format!("Invalid opening.temporaryRateUntil: {}", u_str))?;
                if ud > op_as_of {
                    let tm = clamp_rate_m(resolve_rate_millionths(0, Some(c_pct))?);
                    temporary.push((op_as_of, ud, tm, RateChangePaymentRule::Keep));
                }
            }
        }
        if op.accrual_suspended {
            suspensions.push((op_as_of, false, true));
        }
    }

    for r in &input.rate_overrides {
        if !event_known_on(&r.entered_date, as_known_on)? {
            continue;
        }
        let d = Ymd::parse(&r.effective_date)
            .ok_or_else(|| format!("Invalid rate override date: {}", r.effective_date))?;
        let rm = clamp_rate_m(resolve_rate_millionths(r.annual_rate_bps, r.annual_rate_pct)?);
        permanent.push((d, rm, true, RateChangePaymentRule::Recalculate));
    }

    for ch in &input.changes {
        match ch {
            ServicingChange::Rate {
                effective_date,
                entered_date,
                annual_rate_bps,
                annual_rate_pct,
                until,
                payment,
                ..
            } => {
                if !event_known_on(entered_date, as_known_on)? {
                    continue;
                }
                let eff = Ymd::parse(effective_date)
                    .ok_or_else(|| format!("Invalid change effectiveDate: {}", effective_date))?;
                let rm = clamp_rate_m(resolve_rate_millionths(*annual_rate_bps, *annual_rate_pct)?);
                if let Some(u_str) = until {
                    let ud = Ymd::parse(u_str)
                        .ok_or_else(|| format!("Invalid rate change until date: {}", u_str))?;
                    if ud > eff {
                        temporary.push((eff, ud, rm, *payment));
                    }
                } else {
                    permanent.push((eff, rm, true, *payment));
                }
            }
            ServicingChange::AccrualSuspend {
                effective_date,
                entered_date,
                ..
            } => {
                if !event_known_on(entered_date, as_known_on)? {
                    continue;
                }
                let eff = Ymd::parse(effective_date)
                    .ok_or_else(|| format!("Invalid change effectiveDate: {}", effective_date))?;
                suspensions.push((eff, true, true));
            }
            ServicingChange::AccrualResume {
                effective_date,
                entered_date,
                ..
            } => {
                if !event_known_on(entered_date, as_known_on)? {
                    continue;
                }
                let eff = Ymd::parse(effective_date)
                    .ok_or_else(|| format!("Invalid change effectiveDate: {}", effective_date))?;
                suspensions.push((eff, true, false));
            }
            _ => {}
        }
    }

    let mut tl = EffectiveRateTimeline {
        base_rate_m: eff_base_rate_m,
        permanent,
        temporary,
        suspensions,
        effective_schedule: Vec::new(),
    };

    let mut candidate_dates: Vec<Ymd> = Vec::new();
    for &(d, _, _, _) in &tl.permanent {
        candidate_dates.push(d);
    }
    for &(d, u, _, _) in &tl.temporary {
        candidate_dates.push(d);
        candidate_dates.push(u);
    }
    for &(d, _, _) in &tl.suspensions {
        candidate_dates.push(d);
    }
    candidate_dates.sort();
    candidate_dates.dedup();

    let mut prev_r = tl.base_rate_m;
    for d in candidate_dates {
        let r = tl.effective_rate_at(d);
        if r != prev_r || (tl.effective_schedule.is_empty() && r != tl.base_rate_m) {
            tl.effective_schedule.push((d, r));
            prev_r = r;
        }
    }
    Ok(tl)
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

    // Parse mid-life onboarding state (#35, #52, #69) if present
    struct ParsedOpening<'a> {
        as_of: Ymd,
        next_due: Option<Ymd>,
        op: &'a ServicingOpeningState,
        unpaid_bills: Vec<(Ymd, i64, Option<i64>, Option<i64>)>,
        charged_through: Option<Ymd>,
        current_period_start: Option<Ymd>,
        exact_carry: Option<DsiExactCarry>,
    }
    let opening_parsed: Option<ParsedOpening<'_>> = if let Some(op) = &input.opening {
        let op_as_of = Ymd::parse(&op.as_of)
            .ok_or_else(|| format!("Invalid opening.asOf: {}", op.as_of))?;
        let op_next_due = if op.payments_left == 0 && op.next_due_date.trim().is_empty() {
            None
        } else {
            Some(
                Ymd::parse(&op.next_due_date)
                    .ok_or_else(|| format!("Invalid opening.nextDueDate: {}", op.next_due_date))?,
            )
        };
        if !(0..=MAX_MONETARY_CENTS).contains(&op.principal_cents)
            || !(-MAX_MONETARY_CENTS..=MAX_MONETARY_CENTS).contains(&op.unpaid_interest_cents)
            || !(0..=MAX_MONETARY_CENTS).contains(&op.accrued_since_due_date_cents)
            || !(0..=MAX_MONETARY_CENTS).contains(&op.paid_ahead_cents)
            || !(0..=MAX_MONETARY_CENTS).contains(&op.unpaid_fees_cents)
        {
            return Err("Opening balance fields out of supported range".into());
        }
        if let Some(sp) = op.scheduled_principal_cents {
            if !(0..=MAX_MONETARY_CENTS).contains(&sp) {
                return Err("opening.scheduledPrincipalCents out of supported range".into());
            }
        }
        if let Some(dd) = op.due_day {
            if !(1..=31).contains(&dd) {
                return Err("opening.dueDay must be 1..=31".into());
            }
        }
        if let Some(ca) = op.current_period_anchor_day {
            if !(1..=31).contains(&ca) {
                return Err("opening.currentPeriodAnchorDay must be 1..=31".into());
            }
        }
        let op_charged_through = match &op.interest_charged_through {
            Some(s) if !s.trim().is_empty() => Some(
                Ymd::parse(s)
                    .ok_or_else(|| format!("Invalid opening.interestChargedThrough: {}", s))?,
            ),
            _ => None,
        };
        let op_current_period_start = match &op.current_period_start {
            Some(s) if !s.trim().is_empty() => Some(
                Ymd::parse(s)
                    .ok_or_else(|| format!("Invalid opening.currentPeriodStart: {}", s))?,
            ),
            _ => None,
        };
        if op.payments_left > 360 {
            return Err("opening.paymentsLeft must be 0..=360".into());
        }
        let mut parsed_unpaid_bills = Vec::with_capacity(op.unpaid_bills.len());
        for ub in &op.unpaid_bills {
            let d = Ymd::parse(&ub.due_date)
                .ok_or_else(|| format!("Invalid opening unpaidBill dueDate: {}", ub.due_date))?;
            if !(1..=MAX_MONETARY_CENTS).contains(&ub.remaining_cents) {
                return Err("opening.unpaidBills remainingCents out of range".into());
            }
            if let Some(rp) = ub.remaining_principal_cents {
                if !(0..=ub.remaining_cents).contains(&rp) {
                    return Err("opening.unpaidBills remainingPrincipalCents out of range".into());
                }
            }
            if let Some(ri) = ub.remaining_interest_cents {
                if !(0..=ub.remaining_cents).contains(&ri) {
                    return Err("opening.unpaidBills remainingInterestCents out of range".into());
                }
            }
            parsed_unpaid_bills.push((
                d,
                ub.remaining_cents,
                ub.remaining_principal_cents,
                ub.remaining_interest_cents,
            ));
        }
        let exact_carry = match (&op.accrual_carry_exact_num, &op.accrual_carry_exact_den) {
            (Some(rn_s), Some(rd_s)) => {
                let rn = rn_s
                    .parse::<i64>()
                    .map_err(|_| format!("Invalid opening.accrualCarryExactNum: {}", rn_s))?;
                let rd = rd_s
                    .parse::<i64>()
                    .map_err(|_| format!("Invalid opening.accrualCarryExactDen: {}", rd_s))?;
                if rd <= 0 {
                    return Err("opening.accrualCarryExactDen must be > 0".into());
                }
                Some(DsiExactCarry {
                    rem_num: rn,
                    rem_den: rd,
                    booked_cents: op.accrual_carry_booked_cents,
                })
            }
            _ => None,
        };
        Some(ParsedOpening {
            as_of: op_as_of,
            next_due: op_next_due,
            op,
            unpaid_bills: parsed_unpaid_bills,
            charged_through: op_charged_through,
            current_period_start: op_current_period_start,
            exact_carry,
        })
    } else {
        None
    };

    // Build order-independent two-list rate & suspension timeline (#65, #69)
    let rate_timeline = build_effective_rate_timeline(input, base_rate_m, as_known_on, &clamp_rate_m)?;
    let effective_base_rate_m = rate_timeline.base_rate_m;
    let rate_overrides_m = rate_timeline.effective_schedule.clone();
    let mut rate_recalc_dates: HashMap<Ymd, RateChangePaymentRule> = HashMap::new();
    for &(d, _, _, rule) in &rate_timeline.permanent {
        rate_recalc_dates.insert(d, rule);
    }
    for &(d, u, _, rule) in &rate_timeline.temporary {
        rate_recalc_dates.insert(d, rule);
        rate_recalc_dates.insert(u, rule);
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
    let accrual_suspended_as_of_snapshot = rate_timeline.is_suspended_at(snapshot);
    let mut cancel_date_as_of: Option<Ymd> = None;
    let mut forgive_events: Vec<(Ymd, usize, i64, i64, i64, bool)> = Vec::new();
    let mut re_age_events: Vec<(Ymd, bool)> = Vec::new();

    for pc in &parsed_changes {
        match pc.change {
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
        let due = if opening_parsed.is_none() {
            due_override_map
                .get(&period)
                .copied()
                .unwrap_or_else(|| input.payment_frequency.due_date_for_period(start, period))
        } else {
            input.payment_frequency.due_date_for_period(start, period)
        };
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
    let first_due_anchor_day = if let Some(po) = &opening_parsed {
        po.op
            .current_period_anchor_day
            .or(po.op.due_day)
            .or_else(|| po.next_due.map(|d| d.day))
            .unwrap_or(start.day)
    } else {
        start.day
    };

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
    let mut bill_build_start_balance = input.principal_cents;
    let mut opening_unpaid_interest = 0i64;
    let mut opening_unpaid_fees = 0i64;
    let mut onboarding_unpaid_count = 0usize;
    let mut opening_charged_through: Option<Ymd> = None;
    let mut opening_paid_ahead_cents = 0i64;
    let mut opening_exact_carry: Option<DsiExactCarry> = None;
    let mut post_last_bill_anchor: u8;

    if let Some(po) = &opening_parsed {
        let op_as_of = po.as_of;
        let op = po.op;
        schedule_start = op_as_of;
        initial_balance = op.principal_cents;
        bill_build_start_balance = op.scheduled_principal_cents.unwrap_or(op.principal_cents);
        opening_unpaid_interest = op.unpaid_interest_cents;
        opening_unpaid_fees = op.unpaid_fees_cents;
        opening_charged_through = po.charged_through;
        opening_paid_ahead_cents = op.paid_ahead_cents;
        opening_exact_carry = po.exact_carry;
        onboarding_unpaid_count = po.unpaid_bills.len();
        let subsequent_due_day = op
            .due_day
            .or_else(|| po.next_due.map(|d| d.day))
            .unwrap_or(start.day);
        let first_period_anchor = op.current_period_anchor_day.unwrap_or(subsequent_due_day);
        post_last_bill_anchor = subsequent_due_day;
        for &(ub_due, _, _, _) in &po.unpaid_bills {
            active_due_dates.push(ub_due);
            active_change_ids.push(Vec::new());
            period_anchor_days.push(ub_due.day);
        }
        if let Some(op_next_due) = po.next_due {
            let mut cur_anc = subsequent_due_day;
            let mut prev_post_due = op_as_of;
            // Support both post-opening-indexed `dueDateOverrides` (1..=paymentsLeft, #52)
            // and origination-indexed `dueDateOverrides` passed alongside `opening` (e.g. A13).
            let has_pre_opening_due_ov = due_override_map.values().any(|&d| d < op_as_of);
            let orig_post_due_ovs: Vec<Ymd> = if has_pre_opening_due_ov {
                let mut pairs: Vec<(u32, Ymd)> = due_override_map
                    .iter()
                    .filter(|(_, &d)| d >= op_as_of)
                    .map(|(&p, &d)| (p, d))
                    .collect();
                pairs.sort_by_key(|(p, _)| *p);
                pairs.into_iter().map(|(_, d)| d).collect()
            } else {
                Vec::new()
            };
            for k in 0..op.payments_left {
                let pno = k + 1;
                let default_d = if k == 0 {
                    op_next_due
                } else if input.payment_frequency == PaymentFrequency::Monthly {
                    op_next_due.add_months(k as i32, Some(subsequent_due_day))
                } else {
                    input.payment_frequency.due_date_for_period(op_next_due, k)
                };
                let ov_opt = if has_pre_opening_due_ov {
                    orig_post_due_ovs.get(k as usize).copied()
                } else {
                    due_override_map.get(&pno).copied()
                };
                let (d, this_anc) = if let Some(ov) = ov_opt {
                    if ov < prev_post_due {
                        return Err(format!(
                            "Bill #{} dueDate {} precedes previous period end {}",
                            pno, ov, prev_post_due
                        ));
                    }
                    let old_a = if k == 0 { first_period_anchor } else { cur_anc };
                    cur_anc = ov.day;
                    post_last_bill_anchor = ov.day;
                    (ov, old_a)
                } else {
                    let a = if k == 0 { first_period_anchor } else { cur_anc };
                    (default_d, a)
                };
                prev_post_due = d;
                active_due_dates.push(d);
                active_change_ids.push(Vec::new());
                period_anchor_days.push(this_anc);
            }
        }
    } else {
        let mut cur_anc = first_due_anchor_day;
        for (idx, &d) in orig_due_dates.iter().enumerate() {
            let pno = (idx + 1) as u32;
            let this_anc = if let Some(&ov) = due_override_map.get(&pno) {
                let prev_a = cur_anc;
                if ov.day != cur_anc {
                    cur_anc = ov.day;
                }
                prev_a
            } else {
                cur_anc
            };
            active_due_dates.push(d);
            active_change_ids.push(Vec::new());
            period_anchor_days.push(this_anc);
        }
        post_last_bill_anchor = cur_anc;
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
                        let last_anchor = post_last_bill_anchor;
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
                due_day,
                ..
            } => {
                let target_due = Ymd::parse(due_date)
                    .ok_or_else(|| format!("Invalid DUE_DATE dueDate: {}", due_date))?;
                let new_due = Ymd::parse(new_due_date)
                    .ok_or_else(|| format!("Invalid DUE_DATE newDueDate: {}", new_due_date))?;
                // Issue #78: validate optional explicit dueDay (1..=31) against newDueDate
                let target_anchor = if let Some(dd) = *due_day {
                    if !(1..=31).contains(&dd) {
                        return Err(format!("DUE_DATE dueDay {} must be 1..=31", dd));
                    }
                    let expected_day = dd.min(days_in_month(new_due.year, new_due.month));
                    if new_due.day != expected_day {
                        return Err(format!(
                            "DUE_DATE dueDay {} does not match newDueDate {} (expected day {})",
                            dd, new_due, expected_day
                        ));
                    }
                    dd
                } else {
                    new_due.day
                };
                if target_due < pc.eff {
                    continue;
                }
                if let Some(pos) = active_due_dates.iter().position(|&d| d == target_due) {
                    // Preserve prior anchor day for the transition period itself (B4: April 15 -> June 1 uses 15th),
                    // then follow `target_anchor` for all subsequent bills (and after the last bill, #72 & #78)!
                    let prev_anchor = period_anchor_days[pos];
                    active_due_dates[pos] = new_due;
                    active_change_ids[pos].push(id.clone());
                    period_anchor_days[pos] = prev_anchor;
                    post_last_bill_anchor = target_anchor;
                    for k in (pos + 1)..active_due_dates.len() {
                        let step = (k - pos) as u32;
                        let shifted = if input.payment_frequency == PaymentFrequency::Monthly {
                            new_due.add_months(step as i32, Some(target_anchor))
                        } else {
                            input.payment_frequency.due_date_for_period(new_due, step)
                        };
                        active_due_dates[k] = shifted;
                        active_change_ids[k].push(id.clone());
                        period_anchor_days[k] = target_anchor;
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
                    let last = *active_due_dates.last().unwrap_or(&schedule_start);
                    let last_anchor = post_last_bill_anchor;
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

    // Build chronological ICMA / 30/360 anchor-day transition schedule (#53, #69, #72, #78)
    let mut anchor_schedule: Vec<(Ymd, u8)> = Vec::new();
    let initial_anchor_day = period_anchor_days
        .get(onboarding_unpaid_count)
        .copied()
        .unwrap_or(first_due_anchor_day);
    anchor_schedule.push((schedule_start, initial_anchor_day));
    for k in (onboarding_unpaid_count + 1)..active_due_dates.len() {
        if period_anchor_days[k] != period_anchor_days[k - 1] {
            anchor_schedule.push((active_due_dates[k - 1], period_anchor_days[k]));
        }
    }
    // Issue #72: if the final bill's due date was moved, transition anchor after the final bill too!
    if let Some(&last_due) = active_due_dates.last() {
        let last_period_anc = period_anchor_days.last().copied().unwrap_or(initial_anchor_day);
        if post_last_bill_anchor != last_period_anc {
            anchor_schedule.push((last_due, post_last_bill_anchor));
        }
    }
    let effective_first_anchor = initial_anchor_day;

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
    let mut current_rate_m = effective_base_rate_m;
    let mut balance = bill_build_start_balance;
    let mut prev_due = if let Some(po) = &opening_parsed {
        if input.billing_model != BillingModel::DailySimpleInterest {
            opening_charged_through.or(po.current_period_start).unwrap_or(schedule_start)
        } else {
            po.current_period_start.unwrap_or(schedule_start)
        }
    } else {
        schedule_start
    };
    let mut bills: Vec<ServicingBill> = Vec::with_capacity(total_terms as usize);
    let mut bill_dates: Vec<(Ymd, Ymd)> = Vec::with_capacity(total_terms as usize);
    let mut deferred_carried_after: Vec<i64> = Vec::with_capacity(total_terms as usize);
    let mut deferred_interest: i64 = 0;
    let mut skip_next_bill_add: i64 = 0;
    let mut skip_at_end_interest: i64 = 0;
    let mut waived_skip_intervals: Vec<(Ymd, Ymd)> = Vec::new();
    let mut at_end_skip_intervals: Vec<(Ymd, Ymd)> = Vec::new();

    let mut applied_term_recalcs: HashSet<usize> = HashSet::new();
    let mut mod_idx = 0usize;
    while mod_idx < bal_mods.len() && bal_mods[mod_idx].0 < schedule_start {
        mod_idx += 1;
    }

    for (idx, &due) in active_due_dates.iter().enumerate() {
        let period = (idx + 1) as u32;
        let anchor_d = period_anchor_days[idx];
        let mut cids = active_change_ids[idx].clone();

        // Onboarding unpaid past-due bills (#35, #68, #69)
        if let Some(po) = &opening_parsed {
            if idx < onboarding_unpaid_count {
                let (_, rem_c, rem_p_opt, rem_i_opt) = po.unpaid_bills[idx];
                let (sched_i, sched_p) = match (rem_i_opt, rem_p_opt) {
                    (Some(ri), Some(rp)) => (ri, rp),
                    (Some(ri), None) => (ri, (rem_c - ri).max(0)),
                    (None, Some(rp)) => ((rem_c - rp).max(0), rp),
                    (None, None) => (0, rem_c),
                };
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
                    scheduled_interest_cents: sched_i,
                    scheduled_fees_cents: 0,
                    scheduled_principal_cents: sched_p,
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
                let has_mid_rate = rate_overrides_m.iter().any(|&(rd, _)| rd > period_start && rd < due);
                if has_mid_rate {
                    let (acc, _) = accrue_across_rates_exact(
                        bal_at_due,
                        period_start,
                        due,
                        effective_base_rate_m,
                        &rate_overrides_m,
                        input.convention,
                        input.rounding_mode,
                        Some(anchor_d),
                        ppy_u32,
                        None,
                        None,
                    )?;
                    period_accrued = acc;
                } else {
                    // Use rate active at period_start (NEVER reach back before a rate change's effectiveDate, #56)
                    let rate_at_start = rate_overrides_m
                        .iter()
                        .rev()
                        .find(|(d, _)| *d <= period_start)
                        .map(|(_, r)| *r)
                        .unwrap_or(effective_base_rate_m);
                    let num = (bal_at_due as i128)
                        .checked_mul(rate_at_start as i128)
                        .ok_or_else(|| "MonthlyOnBalance scheduled interest overflow".to_string())?;
                    let den = (ppy_u32 as i128) * 1_000_000i128;
                    period_accrued = i128_to_i64_checked(
                        round_rational(num, den, input.rounding_mode),
                        "periodAccruedInterestCents",
                    )?;
                }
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
                            effective_base_rate_m,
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
                    effective_base_rate_m,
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

        // Effective rate at period start (respecting RateChangePaymentRule — suspensions NEVER recalculate!)
        let new_rate_entry = rate_overrides_m
            .iter()
            .rev()
            .find(|(d, _)| *d <= period_start)
            .copied();
        let new_rate_m = new_rate_entry.map(|(_, r)| r).unwrap_or(effective_base_rate_m);
        let rate_rule = new_rate_entry
            .and_then(|(d, _)| rate_recalc_dates.get(&d).copied())
            .unwrap_or(RateChangePaymentRule::Keep);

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
                || (mod_delta != 0 && input.contract_payment_cents.is_none())
            {
                let rem_amort_terms = total_terms.saturating_sub(period.max(input.interest_only_periods + 1)) + 1;
                if balance > 0 && rem_amort_terms > 0 {
                    current_pmt = calc_pmt_equal(balance, new_rate_m, rem_amort_terms);
                }
            }
            if rate_rule != RateChangePaymentRule::ReduceByInterestSaved {
                current_rate_m = new_rate_m;
            }
        }
        // If active rate was lowered via SCRA ReduceByInterestSaved, compute per-bill interest reduction
        let active_scra_rate = new_rate_entry.and_then(|(d, r)| {
            if rate_recalc_dates.get(&d) == Some(&RateChangePaymentRule::ReduceByInterestSaved) && r < effective_base_rate_m {
                Some(r)
            } else {
                None
            }
        });
        if scra_interest_reduction == 0 {
            if let Some(scra_r) = active_scra_rate {
                let old_int = try_interest_cents_exact(
                    balance,
                    effective_base_rate_m,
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
            match s_rule {
                SkipInterestRule::Waived => {
                    waived_skip_intervals.push((period_start, due));
                }
                SkipInterestRule::NextBill => {
                    skip_next_bill_add = checked_add_i64(skip_next_bill_add, period_accrued, "skipNextBillAddCents")?;
                }
                SkipInterestRule::AtEnd => {
                    skip_at_end_interest = checked_add_i64(skip_at_end_interest, period_accrued, "skipAtEndInterestCents")?;
                    at_end_skip_intervals.push((period_start, due));
                }
                SkipInterestRule::NextPayments => {
                    deferred_interest = checked_add_i64(deferred_interest, period_accrued, "deferredInterestCents")?;
                }
            }
            (0i64, 0i64)
        } else {
            let add_now = skip_next_bill_add;
            skip_next_bill_add = 0;
            let end_now = if period == total_terms {
                let v = skip_at_end_interest;
                skip_at_end_interest = 0;
                v
            } else {
                0
            };
            let total_int = checked_add_i64(
                checked_add_i64(
                    checked_add_i64(period_accrued, deferred_interest, "scheduledInterestCents")?,
                    add_now,
                    "scheduledInterestCents",
                )?,
                end_now,
                "scheduledInterestCents",
            )?;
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
                let target_pmt = checked_add_i64(
                    (base_target - scra_interest_reduction).max(0),
                    add_now,
                    "targetPaymentCents",
                )?;
                // Issue #23: never bill more than the agreed payment (+ explicit NEXT_BILL skip interest); carry excess forward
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

    // Issue #52 & #69: If onboarding had cash already paid ahead toward post-opening bill(s), pre-credit FIFO cleanly.
    if opening_paid_ahead_cents > 0 {
        let mut pa_rem = opening_paid_ahead_cents;
        for b in bills.iter_mut().skip(onboarding_unpaid_count) {
            if pa_rem <= 0 {
                break;
            }
            let cap = pa_rem.min(b.remaining_due_cents);
            let pi = cap.min(b.scheduled_interest_cents);
            let pp = (cap - pi).min(b.scheduled_principal_cents);
            let spent = pi + pp;
            b.paid_interest_cents += pi;
            b.paid_principal_cents += pp;
            b.total_paid_cents += spent;
            b.remaining_due_cents = (b.remaining_due_cents - spent).max(0);
            pa_rem -= spent;
        }
    }

    // Issue #68: Collect live chronological RECALCULATE / REDUCE_BY_INTEREST_SAVED events (effective <= snapshot)
    // so recalculated payments use actual remaining principal minus unpaid due-bill principal, not the original schedule!
    #[derive(Clone, Debug)]
    enum LiveRecalcKind {
        TermRecalculate,
        RateRecalculate { new_rate_m: i64 },
        RateReduceByInterestSaved { old_rate_m: i64, new_rate_m: i64 },
    }
    let mut live_recalc_events: Vec<(Ymd, LiveRecalcKind)> = Vec::new();
    for &(t_eff, t_rule, _) in &term_recalc_after {
        if t_eff <= snapshot && t_rule == TermChangePaymentRule::Recalculate {
            live_recalc_events.push((t_eff, LiveRecalcKind::TermRecalculate));
        }
    }
    for &(d, _, _, rule) in &rate_timeline.permanent {
        if d <= snapshot {
            match rule {
                RateChangePaymentRule::Recalculate => {
                    let nr = rate_timeline.contract_rate_at(d).0;
                    live_recalc_events.push((d, LiveRecalcKind::RateRecalculate { new_rate_m: nr }));
                }
                RateChangePaymentRule::ReduceByInterestSaved => {
                    let prev_d = d.add_days(-1);
                    let old_r = rate_timeline.contract_rate_at(prev_d).0;
                    let new_r = rate_timeline.contract_rate_at(d).0;
                    live_recalc_events.push((
                        d,
                        LiveRecalcKind::RateReduceByInterestSaved {
                            old_rate_m: old_r,
                            new_rate_m: new_r,
                        },
                    ));
                }
                RateChangePaymentRule::Keep => {}
            }
        }
    }
    for &(d, u, _, rule) in &rate_timeline.temporary {
        if d <= snapshot {
            match rule {
                RateChangePaymentRule::Recalculate => {
                    let nr = rate_timeline.contract_rate_at(d).0;
                    live_recalc_events.push((d, LiveRecalcKind::RateRecalculate { new_rate_m: nr }));
                }
                RateChangePaymentRule::ReduceByInterestSaved => {
                    let prev_d = d.add_days(-1);
                    let old_r = rate_timeline.contract_rate_at(prev_d).0;
                    let new_r = rate_timeline.contract_rate_at(d).0;
                    live_recalc_events.push((
                        d,
                        LiveRecalcKind::RateReduceByInterestSaved {
                            old_rate_m: old_r,
                            new_rate_m: new_r,
                        },
                    ));
                }
                RateChangePaymentRule::Keep => {}
            }
        }
        if u <= snapshot {
            match rule {
                RateChangePaymentRule::Recalculate => {
                    let nr = rate_timeline.contract_rate_at(u).0;
                    live_recalc_events.push((u, LiveRecalcKind::RateRecalculate { new_rate_m: nr }));
                }
                RateChangePaymentRule::ReduceByInterestSaved => {
                    let nr = rate_timeline.contract_rate_at(u).0;
                    live_recalc_events.push((u, LiveRecalcKind::RateRecalculate { new_rate_m: nr }));
                }
                RateChangePaymentRule::Keep => {}
            }
        }
    }
    live_recalc_events.sort_by_key(|(d, _)| *d);

    let mut live_recalc_idx = 0usize;
    let mut live_recalc_occurred = false;
    let apply_live_recalc_up_to = |cutoff: Ymd,
                                   strict_before: bool,
                                   lr_idx: &mut usize,
                                   did_recalc: &mut bool,
                                   real_principal: i64,
                                   b_list: &mut [ServicingBill],
                                   bd_list: &[(Ymd, Ymd)],
                                   dc_list: &mut [i64],
                                   pa_list: &[u8]|
     -> Result<(), String> {
        while *lr_idx < live_recalc_events.len()
            && (if strict_before {
                live_recalc_events[*lr_idx].0 < cutoff
            } else {
                live_recalc_events[*lr_idx].0 <= cutoff
            })
        {
            let (ev_date, kind) = live_recalc_events[*lr_idx].clone();
            *lr_idx += 1;
            // First future bill strictly after `ev_date`
            let Some(first_fut) = bd_list.iter().position(|&(_, d)| d > ev_date) else {
                continue;
            };
            // Unpaid principal already billed on due bills (`d <= ev_date`) must NOT be double-counted (#68)!
            let mut unpaid_due_billed_prin = 0i64;
            for (i, b) in b_list.iter().enumerate() {
                if bd_list[i].1 <= ev_date && b.remaining_due_cents > 0 {
                    let rem_p = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                    unpaid_due_billed_prin =
                        checked_add_i64(unpaid_due_billed_prin, rem_p, "unpaidDueBilledPrin")?;
                }
            }
            let recalc_bal = (real_principal - unpaid_due_billed_prin).max(0);
            let rem_terms = (b_list.len() - first_fut) as u32;
            if rem_terms == 0 {
                continue;
            }
            let base_new_pmt_opt = match &kind {
                LiveRecalcKind::TermRecalculate => {
                    let r_now = rate_timeline.contract_rate_at(ev_date).0;
                    Some(calc_pmt_equal(recalc_bal, r_now, rem_terms))
                }
                LiveRecalcKind::RateRecalculate { new_rate_m } => {
                    Some(calc_pmt_equal(recalc_bal, *new_rate_m, rem_terms))
                }
                LiveRecalcKind::RateReduceByInterestSaved { .. } => None,
            };

            let mut sim_bal = recalc_bal;
            let mut sim_deferred = if first_fut > 0 { dc_list[first_fut - 1] } else { 0 };
            let mut sim_prev_due = if first_fut > 0 {
                bd_list[first_fut - 1].1
            } else {
                schedule_start
            };
            let last_idx = b_list.len() - 1;
            for idx in first_fut..b_list.len() {
                let due = bd_list[idx].1;
                let p_start = sim_prev_due;
                let anchor_d = pa_list.get(idx).copied().unwrap_or(effective_first_anchor);
                let period = b_list[idx].bill_no;
                let is_skipped = skipped_set.contains(&period) && idx < last_idx;
                if b_list[idx].total_paid_cents > 0 {
                    // Already had cash applied ahead of schedule — keep it intact and advance balance
                    sim_bal = (sim_bal - (b_list[idx].scheduled_principal_cents - b_list[idx].paid_principal_cents).max(0)).max(0);
                    sim_prev_due = due;
                    continue;
                }
                let p_accrued = if sim_bal <= 0 {
                    0
                } else if input.billing_model == BillingModel::MonthlyOnBalance {
                    let has_mid = rate_overrides_m.iter().any(|&(rd, _)| rd > p_start && rd < due);
                    if has_mid {
                        accrue_across_rates_exact(
                            sim_bal,
                            p_start,
                            due,
                            effective_base_rate_m,
                            &rate_overrides_m,
                            input.convention,
                            input.rounding_mode,
                            Some(anchor_d),
                            ppy_u32,
                            None,
                            None,
                        )?
                        .0
                    } else {
                        let r_s = rate_overrides_m
                            .iter()
                            .rev()
                            .find(|(d, _)| *d <= p_start)
                            .map(|(_, r)| *r)
                            .unwrap_or(effective_base_rate_m);
                        let num = (sim_bal as i128)
                            .checked_mul(r_s as i128)
                            .ok_or_else(|| "Recalc MOB interest overflow".to_string())?;
                        let den = (ppy_u32 as i128) * 1_000_000i128;
                        i128_to_i64_checked(round_rational(num, den, input.rounding_mode), "recalcMobInt")?
                    }
                } else {
                    accrue_across_rates_exact(
                        sim_bal,
                        p_start,
                        due,
                        effective_base_rate_m,
                        &rate_overrides_m,
                        input.convention,
                        input.rounding_mode,
                        Some(anchor_d),
                        ppy_u32,
                        None,
                        None,
                    )?
                    .0
                };

                let mut dated_pmt_ov: Option<i64> = None;
                for (_, c_eff, fd, ld, p_cents) in &dated_payment_changes {
                    if due >= *c_eff && due >= *fd && ld.is_none_or(|l| due <= l) {
                        dated_pmt_ov = Some(*p_cents);
                    }
                }

                let (si, sp) = if is_skipped {
                    let s_rule = skip_interest_rule_by_period
                        .get(&period)
                        .copied()
                        .unwrap_or(SkipInterestRule::NextPayments);
                    if s_rule == SkipInterestRule::NextPayments {
                        sim_deferred = checked_add_i64(sim_deferred, p_accrued, "recalcDeferred")?;
                    }
                    (0, 0)
                } else {
                    let tot_i = checked_add_i64(p_accrued, sim_deferred, "recalcSchedInt")?;
                    if idx == last_idx {
                        sim_deferred = 0;
                        (tot_i, sim_bal)
                    } else {
                        let target = if let Some(ov_p) = dated_pmt_ov.or_else(|| pay_override_map.get(&period).copied()) {
                            ov_p
                        } else if let Some(new_p) = base_new_pmt_opt {
                            new_p
                        } else if let LiveRecalcKind::RateReduceByInterestSaved { old_rate_m, new_rate_m } = kind {
                            let old_i = if sim_bal > 0 {
                                try_interest_cents_exact(
                                    sim_bal,
                                    old_rate_m,
                                    p_start,
                                    due,
                                    input.convention,
                                    input.rounding_mode,
                                    Some(anchor_d),
                                    ppy_u32,
                                )?
                            } else {
                                0
                            };
                            let new_i = if sim_bal > 0 {
                                try_interest_cents_exact(
                                    sim_bal,
                                    new_rate_m,
                                    p_start,
                                    due,
                                    input.convention,
                                    input.rounding_mode,
                                    Some(anchor_d),
                                    ppy_u32,
                                )?
                            } else {
                                0
                            };
                            let saved = (old_i - new_i).max(0);
                            (initial_pmt - saved).max(0)
                        } else {
                            initial_pmt
                        };
                        let ib = tot_i.min(target);
                        sim_deferred = tot_i - ib;
                        let max_non_balloon = (sim_bal - balloon_cents).max(0);
                        (ib, (target - ib).min(max_non_balloon))
                    }
                };
                let closing = (sim_bal - sp).max(0);
                let inst_due = checked_add_i64(si, sp, "recalcTotalDue")?;
                let td = if input.fees_count_toward_delinquency {
                    checked_add_i64(inst_due, b_list[idx].scheduled_fees_cents, "recalcTotalDue")?
                } else {
                    inst_due
                };
                let eff_r = rate_timeline.effective_rate_at(p_start);
                b_list[idx].annual_rate_bps = (eff_r + 50) / 100;
                b_list[idx].opening_balance_cents = sim_bal;
                b_list[idx].scheduled_interest_cents = si;
                b_list[idx].scheduled_principal_cents = sp;
                b_list[idx].total_due_cents = td;
                b_list[idx].remaining_due_cents = td;
                b_list[idx].closing_balance_cents = closing;
                dc_list[idx] = sim_deferred;
                sim_bal = closing;
                sim_prev_due = due;
            }
            *did_recalc = true;
        }
        Ok(())
    };

    // Helper for chronological RE_AGE (#51): clear past-due status on missed bills due <= re_date
    // and, when move_missed_to_end == true, append that many bills at the end preserving scheduled principal sum!
    let mut re_age_idx = 0usize;
    let apply_re_age_up_to = |cutoff: Ymd,
                              r_idx: &mut usize,
                              b_list: &mut Vec<ServicingBill>,
                              bd_list: &mut Vec<(Ymd, Ymd)>,
                              dc_list: &mut Vec<i64>,
                              pa_list: &mut Vec<u8>|
     -> Result<(), String> {
        while *r_idx < re_age_events.len() && re_age_events[*r_idx].0 <= cutoff {
            let (re_date, move_to_end) = re_age_events[*r_idx];
            *r_idx += 1;
            let mut moved_bills: Vec<(i64, i64, i64)> = Vec::new();
            for (b, &(_, due_y)) in b_list.iter_mut().zip(bd_list.iter()) {
                if due_y <= re_date && b.remaining_due_cents > 0 {
                    let rem_i = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                    let rem_p = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                    let rem_t = b.remaining_due_cents;
                    if move_to_end {
                        // Transfer unpaid scheduled principal/interest to appended end bill (preserves schedule conservation!)
                        b.scheduled_interest_cents = b.paid_interest_cents;
                        b.scheduled_principal_cents = b.paid_principal_cents;
                        b.total_due_cents = b.total_paid_cents;
                        moved_bills.push((rem_i, rem_p, rem_t));
                    }
                    b.remaining_due_cents = 0;
                    b.days_past_due = 0;
                    b.status = "PAID".into();
                }
            }
            if move_to_end && !moved_bills.is_empty() {
                for (mi, mp, _mt) in moved_bills {
                    if b_list.len() >= 360 {
                        break;
                    }
                    let last_due = bd_list.last().map(|&(_, d)| d).unwrap_or(re_date);
                    let last_anc = pa_list.last().copied().unwrap_or(last_due.day);
                    let next_d = if input.payment_frequency == PaymentFrequency::Monthly {
                        last_due.add_months(1, Some(last_anc))
                    } else {
                        input.payment_frequency.due_date_for_period(last_due, 1)
                    };
                    let open_d = if input.pre_bill_days > 0 {
                        let sh = next_d.add_days(-(input.pre_bill_days as i64));
                        if sh < last_due { last_due } else { sh }
                    } else {
                        next_d
                    };
                    let new_no = (b_list.len() + 1) as u32;
                    let td = checked_add_i64(mi, mp, "reAgeBillTotalDue")?;
                    bd_list.push((open_d, next_d));
                    dc_list.push(0);
                    pa_list.push(last_anc);
                    b_list.push(ServicingBill {
                        bill_no: new_no,
                        period_start: last_due.to_iso(),
                        open_date: open_d.to_iso(),
                        due_date: next_d.to_iso(),
                        annual_rate_bps: b_list.last().map(|b| b.annual_rate_bps).unwrap_or((base_rate_m + 50) / 100),
                        opening_balance_cents: mp,
                        balance_mod_cents: 0,
                        scheduled_interest_cents: mi,
                        scheduled_fees_cents: 0,
                        scheduled_principal_cents: mp,
                        total_due_cents: td,
                        paid_interest_cents: 0,
                        paid_fees_cents: 0,
                        paid_principal_cents: 0,
                        total_paid_cents: 0,
                        remaining_due_cents: td,
                        closing_balance_cents: 0,
                        status: "UPCOMING".into(),
                        days_past_due: 0,
                        split_payment: false,
                        payments: Vec::new(),
                        change_ids: vec!["RE_AGE".into()],
                    });
                }
            }
        }
        Ok(())
    };

    // Helper for Issue #48 (FTC 16 CFR § 444.4): dated fee cash fills ONLY a gap the fee itself created
    // on bills already due (or on the single next future bill if this payment was large enough to cover it in full),
    // and NEVER carries leftover fee cash onto a later bill!
    let credit_dated_fee_gaps = |eff: Ymd,
                                 net_cash: i64,
                                 dated_fees_paid: i64,
                                 rem_before: &[i64],
                                 order: &[usize],
                                 b_list: &mut [ServicingBill],
                                 bd_list: &[(Ymd, Ymd)]|
     -> Result<(), String> {
        if dated_fees_paid <= 0 || input.fees_count_toward_delinquency {
            return Ok(());
        }
        let mut fee_credit = dated_fees_paid;
        let due_rem_before_total: i64 = b_list
            .iter()
            .enumerate()
            .filter(|&(i, _)| bd_list[i].1 <= eff)
            .map(|(i, _)| rem_before[i])
            .sum();
        let cash_after_due = (net_cash - due_rem_before_total).max(0);
        for &bi in order {
            if fee_credit <= 0 {
                break;
            }
            let due_y = bd_list[bi].1;
            let b = &mut b_list[bi];
            if due_y <= eff {
                if b.remaining_due_cents <= 0 {
                    continue;
                }
                let take = fee_credit.min(b.remaining_due_cents);
                let i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                let p_rem = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                let ci = take.min(i_rem);
                let cp = (take - ci).min(p_rem);
                let cf = take - ci - cp;
                b.paid_interest_cents = checked_add_i64(b.paid_interest_cents, ci, "paidInterestCents")?;
                b.paid_principal_cents = checked_add_i64(b.paid_principal_cents, cp, "paidPrincipalCents")?;
                b.paid_fees_cents = checked_add_i64(b.paid_fees_cents, cf, "paidFeesCents")?;
                b.total_paid_cents = checked_add_i64(b.total_paid_cents, take, "billTotalPaidCents")?;
                b.remaining_due_cents = (b.remaining_due_cents - take).max(0);
                fee_credit -= take;
            } else if rem_before[bi] > 0 {
                // Issue #66: look ONLY at the first upcoming bill that was unpaid before this deposit
                // (whether or not this deposit already paid it in full). Never carry fee cash onto a later bill!
                if b.remaining_due_cents > 0 && cash_after_due >= rem_before[bi] {
                    let take = fee_credit.min(b.remaining_due_cents);
                    let i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                    let p_rem = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                    let ci = take.min(i_rem);
                    let cp = (take - ci).min(p_rem);
                    let cf = take - ci - cp;
                    b.paid_interest_cents = checked_add_i64(b.paid_interest_cents, ci, "paidInterestCents")?;
                    b.paid_principal_cents = checked_add_i64(b.paid_principal_cents, cp, "paidPrincipalCents")?;
                    b.paid_fees_cents = checked_add_i64(b.paid_fees_cents, cf, "paidFeesCents")?;
                    b.total_paid_cents = checked_add_i64(b.total_paid_cents, take, "billTotalPaidCents")?;
                    b.remaining_due_cents = (b.remaining_due_cents - take).max(0);
                }
                break;
            }
        }
        Ok(())
    };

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
        let mut dep_refund_sum_known = 0i64;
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
            // Issue #76: reject refunds whose combined total exceeds the deposit amount
            if event_known_on(&r.entered_date, as_known_on)? {
                dep_refund_sum_known =
                    checked_add_i64(dep_refund_sum_known, r.amount_cents, "depositRefundSumCents")?;
                if dep_refund_sum_known > dep.amount_cents {
                    return Err(format!(
                        "Refunds on deposit {} ({}¢) exceed deposit amount ({}¢)",
                        dep.id, dep_refund_sum_known, dep.amount_cents
                    ));
                }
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
    let mut held_early_payments_cents = 0i64;
    let mut unused_interest_credit_cents = 0i64;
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

    let mut mob_closing_last_assessed: Option<Ymd> = None;
    let mut mob_closing_billed_unpaid_interest: i64 = 0;
    let mut mob_closing_stub_interest: i64 = 0;
    let mut dsi_closing_unpaid_interest: i64 = opening_unpaid_interest;
    let mut dsi_closing_carry: Option<DsiExactCarry> = None;
    let mut amort_unapplied_int_credit_final: i64 = 0;
    let mut amort_post_near_payoff_final: Option<(Ymd, i64, i64)> = None;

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
                held_until_due_date: None,
            });
        }
        dsi_principal = 0;
        dsi_unpaid_interest = 0;
        paid_off_date = Some(cancel_d);
        amort_paid_off = true;
    } else if input.billing_model == BillingModel::DailySimpleInterest {
        let mut forgive_idx = 0usize;
        let mut int_adj_idx = 0usize;
        let mut dsi_at_end_deferred_int = 0i64;
        let mut dsi_at_end_released = false;
        let has_rate_change_on_start = rate_overrides_m.iter().any(|&(d, _)| d == schedule_start);
        let mut dsi_wbp_state = if input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod {
            opening_exact_carry
                .filter(|_| !has_rate_change_on_start)
                .map(WithinBillingPeriodAccrual::from_carry)
                .unwrap_or_else(WithinBillingPeriodAccrual::new)
        } else {
            WithinBillingPeriodAccrual::new()
        };
        let mut dsi_stretch_carry: Option<DsiExactCarry> = if input.interest_rounding_rule == DsiInterestRoundingRule::PerPayment
            && !has_rate_change_on_start
        {
            opening_exact_carry
        } else {
            None
        };
        let final_due_date_dsi = bill_dates.last().map(|&(_, d)| d);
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

        // Helper for DSI accrual honoring waived SKIP intervals, AT_END SKIP intervals (#51),
        // anchor transitions (#53, #71, #72), WITHIN_BILLING_PERIOD (#62), and exact handoff carry (#76).
        let accrue_dsi_segment = |prin: i64,
                                  from: Ymd,
                                  to: Ymd,
                                  unpaid_int: &mut i64,
                                  at_end_int: &mut i64,
                                  wbp: &mut WithinBillingPeriodAccrual,
                                  stretch_carry: &mut Option<DsiExactCarry>,
                                  cur_bill_dates: &[(Ymd, Ymd)],
                                  lines: &mut Vec<AccrualStretchLine>,
                                  note: &str|
         -> Result<(), String> {
            if prin <= 0 || to <= from {
                return Ok(());
            }
            let due_dates_now: Vec<Ymd> = cur_bill_dates.iter().map(|&(_, d)| d).collect();
            if waived_skip_intervals.is_empty() && at_end_skip_intervals.is_empty() {
                if input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod {
                    let (acc, _) = accrue_within_billing_period(
                        prin,
                        from,
                        to,
                        effective_base_rate_m,
                        &rate_overrides_m,
                        input.convention,
                        input.rounding_mode,
                        effective_first_anchor,
                        &anchor_schedule,
                        ppy_u32,
                        &due_dates_now,
                        wbp,
                        Some(lines),
                        Some(note),
                    )?;
                    *unpaid_int = checked_add_i64(*unpaid_int, acc, "dsiUnpaidInterestCents")?;
                } else {
                    let (acc, _, next_carry) = accrue_across_rates_and_anchors_with_carry(
                        prin,
                        from,
                        to,
                        effective_base_rate_m,
                        &rate_overrides_m,
                        input.convention,
                        input.rounding_mode,
                        Some(effective_first_anchor),
                        &anchor_schedule,
                        ppy_u32,
                        stretch_carry.take(),
                        Some(lines),
                        Some(note),
                    )?;
                    *stretch_carry = next_carry;
                    *unpaid_int = checked_add_i64(*unpaid_int, acc, "dsiUnpaidInterestCents")?;
                }
                return Ok(());
            }
            let mut cuts: Vec<Ymd> = vec![to];
            for &(a, b) in waived_skip_intervals.iter().chain(at_end_skip_intervals.iter()) {
                if a > from && a < to {
                    cuts.push(a);
                }
                if b > from && b < to {
                    cuts.push(b);
                }
            }
            cuts.sort();
            cuts.dedup();
            let mut cur = from;
            for seg_end in cuts {
                if seg_end <= cur {
                    continue;
                }
                let in_waived = waived_skip_intervals.iter().any(|&(a, b)| cur >= a && seg_end <= b);
                if in_waived {
                    *stretch_carry = None;
                    cur = seg_end;
                    continue;
                }
                let in_at_end = at_end_skip_intervals.iter().any(|&(a, b)| cur >= a && seg_end <= b);
                let (acc, _) = if !in_at_end
                    && input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod
                {
                    accrue_within_billing_period(
                        prin,
                        cur,
                        seg_end,
                        effective_base_rate_m,
                        &rate_overrides_m,
                        input.convention,
                        input.rounding_mode,
                        effective_first_anchor,
                        &anchor_schedule,
                        ppy_u32,
                        &due_dates_now,
                        wbp,
                        Some(lines),
                        Some(note),
                    )?
                } else {
                    let (a, er, nc) = accrue_across_rates_and_anchors_with_carry(
                        prin,
                        cur,
                        seg_end,
                        effective_base_rate_m,
                        &rate_overrides_m,
                        input.convention,
                        input.rounding_mode,
                        Some(effective_first_anchor),
                        &anchor_schedule,
                        ppy_u32,
                        if in_at_end { None } else { stretch_carry.take() },
                        Some(lines),
                        Some(if in_at_end { "DSI skipped period interest (AT_END)" } else { note }),
                    )?;
                    if !in_at_end {
                        *stretch_carry = nc;
                    } else {
                        *stretch_carry = None;
                    }
                    (a, er)
                };
                if in_at_end {
                    *at_end_int = checked_add_i64(*at_end_int, acc, "dsiAtEndDeferredInt")?;
                } else {
                    *unpaid_int = checked_add_i64(*unpaid_int, acc, "dsiUnpaidInterestCents")?;
                }
                cur = seg_end;
            }
            Ok(())
        };

        let advance_dsi_to = |target: Ymd,
                              prin: &mut i64,
                              unpaid_int: &mut i64,
                              at_end_int: &mut i64,
                              at_end_rel: &mut bool,
                              cursor: &mut Ymd,
                              m_idx: &mut usize,
                              wbp: &mut WithinBillingPeriodAccrual,
                              stretch_carry: &mut Option<DsiExactCarry>,
                              cur_bill_dates: &[(Ymd, Ymd)],
                              lines: &mut Vec<AccrualStretchLine>|
         -> Result<(), String> {
            while *m_idx < bal_mods_as_of_snapshot.len() && bal_mods_as_of_snapshot[*m_idx].0 <= target {
                let (md, amt) = bal_mods_as_of_snapshot[*m_idx];
                *m_idx += 1;
                if md > *cursor {
                    accrue_dsi_segment(
                        *prin,
                        *cursor,
                        md,
                        unpaid_int,
                        at_end_int,
                        wbp,
                        stretch_carry,
                        cur_bill_dates,
                        lines,
                        "DSI accrual before balance modification",
                    )?;
                    *cursor = md;
                }
                *prin = checked_add_i64(*prin, amt, "dsiPrincipalCents")?.max(0);
                *stretch_carry = None;
                if *prin > MAX_MONETARY_CENTS {
                    return Err(format!("DSI principal exceeds {}", MAX_MONETARY_CENTS));
                }
            }
            if target > *cursor {
                accrue_dsi_segment(
                    *prin,
                    *cursor,
                    target,
                    unpaid_int,
                    at_end_int,
                    wbp,
                    stretch_carry,
                    cur_bill_dates,
                    lines,
                    "DSI accrual",
                )?;
                *cursor = target;
            }
            if !*at_end_rel {
                if let Some(fd) = final_due_date_dsi {
                    if target >= fd && *at_end_int > 0 {
                        *unpaid_int = checked_add_i64(*unpaid_int, *at_end_int, "dsiUnpaidInterestCents")?;
                        *at_end_int = 0;
                        *at_end_rel = true;
                    }
                }
            }
            Ok(())
        };

        let apply_forgiveness_up_to = |cutoff: Ymd,
                                       strict_before: bool,
                                       f_idx: &mut usize,
                                       a_idx: &mut usize,
                                       prin: &mut i64,
                                       unpaid_int: &mut i64,
                                       at_end_int: &mut i64,
                                       at_end_rel: &mut bool,
                                       cursor: &mut Ymd,
                                       m_idx: &mut usize,
                                       wbp: &mut WithinBillingPeriodAccrual,
                                       stretch_carry: &mut Option<DsiExactCarry>,
                                       cur_bill_dates: &[(Ymd, Ymd)],
                                       total_forg: &mut i64,
                                       closed: &mut Option<Ymd>,
                                       df_list: &mut [DatedFeeState],
                                       b_list: &mut [ServicingBill],
                                       lines: &mut Vec<AccrualStretchLine>|
         -> Result<(), String> {
            while *f_idx < forgive_events.len()
                && (if strict_before {
                    forgive_events[*f_idx].0 < cutoff
                } else {
                    forgive_events[*f_idx].0 <= cutoff
                })
            {
                let (fd, _, fp, fi, ff, f_rem) = forgive_events[*f_idx];
                *f_idx += 1;
                // Issue #50: Accrue interest up to `fd` whenever principal changes (fp > 0 or charge-off f_rem);
                // for pure interest/fee forgiveness, subtract directly without splitting the accrual interval!
                if (f_rem || fp > 0) && fd >= *cursor {
                    advance_dsi_to(
                        fd,
                        prin,
                        unpaid_int,
                        at_end_int,
                        at_end_rel,
                        cursor,
                        m_idx,
                        wbp,
                        stretch_carry,
                        cur_bill_dates,
                        lines,
                    )?;
                }
                apply_int_adjs_up_to(fd, a_idx, prin, unpaid_int)?;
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
                    let forg_int = checked_add_i64((*unpaid_int).max(0), *at_end_int, "totalForgivenCents")?;
                    let forg_now = checked_add_i64(
                        checked_add_i64(*prin, forg_int, "totalForgivenCents")?,
                        rem_fees,
                        "totalForgivenCents",
                    )?;
                    *total_forg = checked_add_i64(*total_forg, forg_now, "totalForgivenCents")?;
                    *prin = 0;
                    *unpaid_int = 0;
                    *at_end_int = 0;
                    *stretch_carry = None;
                    if closed.is_none() {
                        *closed = Some(fd);
                    }
                } else {
                    let df_p = fp.min(*prin);
                    *prin -= df_p;
                    if df_p > 0 {
                        *stretch_carry = None;
                    }
                    // Issue #50: full forgiven interest carries forward as interest credit if larger than current accrued
                    let df_i = fi;
                    *unpaid_int = checked_sub_i64(*unpaid_int, df_i, "dsiForgivenInterest")?;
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
                    held_until_due_date: None,
                });
                continue;
            }

            apply_re_age_up_to(
                *eff,
                &mut re_age_idx,
                &mut bills,
                &mut bill_dates,
                &mut deferred_carried_after,
                &mut period_anchor_days,
            )?;

            apply_forgiveness_up_to(
                *eff,
                true,
                &mut forgive_idx,
                &mut int_adj_idx,
                &mut dsi_principal,
                &mut dsi_unpaid_interest,
                &mut dsi_at_end_deferred_int,
                &mut dsi_at_end_released,
                &mut dsi_cursor,
                &mut dsi_bal_mod_idx,
                &mut dsi_wbp_state,
                &mut dsi_stretch_carry,
                &bill_dates,
                &mut total_forgiven_cents,
                &mut paid_off_date,
                &mut dated_fees,
                &mut bills,
                &mut accrual_lines,
            )?;

            apply_live_recalc_up_to(
                *eff,
                true,
                &mut live_recalc_idx,
                &mut live_recalc_occurred,
                dsi_principal,
                &mut bills,
                &bill_dates,
                &mut deferred_carried_after,
                &period_anchor_days,
            )?;

            // Early installment rule (#36, #60, #75): if ON_DUE_DATE and payment arrives before next unpaid due date:
            // - if next_due <= snapshot, hold accrual until next_due;
            // - if next_due > snapshot, hold payment unapplied until next_due (no temporary split that later flips!).
            let mut effective_accrual_date = *eff;
            if input.early_installments == EarlyInstallmentRule::OnDueDate && dep.apply_to.is_empty() {
                if let Some((bi, _)) = bills.iter().enumerate().find(|(_, b)| b.remaining_due_cents > 0) {
                    let next_due = bill_dates[bi].1;
                    if *eff < next_due && net_cash <= bills[bi].remaining_due_cents {
                        if next_due <= snapshot {
                            effective_accrual_date = next_due;
                        } else {
                            held_early_payments_cents = checked_add_i64(
                                held_early_payments_cents,
                                net_cash,
                                "heldEarlyPaymentsCents",
                            )?;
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
                                applied_as_of_snapshot: false,
                                held_until_due_date: Some(next_due.to_iso()),
                            });
                            continue;
                        }
                    }
                }
            }

            if effective_accrual_date >= dsi_cursor {
                advance_dsi_to(
                    effective_accrual_date,
                    &mut dsi_principal,
                    &mut dsi_unpaid_interest,
                    &mut dsi_at_end_deferred_int,
                    &mut dsi_at_end_released,
                    &mut dsi_cursor,
                    &mut dsi_bal_mod_idx,
                    &mut dsi_wbp_state,
                    &mut dsi_stretch_carry,
                    &bill_dates,
                    &mut accrual_lines,
                )?;
            }
            // A deposit terminates the current PER_PAYMENT stretch (fresh carry starts after this payment)
            dsi_stretch_carry = None;
            apply_int_adjs_up_to(
                effective_accrual_date,
                &mut int_adj_idx,
                &mut dsi_principal,
                &mut dsi_unpaid_interest,
            )?;

            // Snapshot bill remaining balances BEFORE this deposit for #48 fee-gap check
            let bill_rem_before: Vec<i64> = bills.iter().map(|b| b.remaining_due_cents).collect();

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

            // Issue #51 (AT_END): if this payment is a full payoff including at_end_deferred_int, release it now!
            if !is_principal_only && dsi_at_end_deferred_int > 0 && dsi_principal > 0 {
                let mut fees_now = 0i64;
                for df in &dated_fees {
                    if df.effective_date <= *eff && df.waived_date.is_none_or(|w| *eff < w) {
                        fees_now += (df.amount_cents - df.paid_cents).max(0);
                    }
                }
                for (b, &(open_y, _)) in bills.iter().zip(bill_dates.iter()) {
                    if open_y <= *eff {
                        fees_now += (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                    }
                }
                let need_with_at_end = fees_now + dsi_unpaid_interest.max(0) + dsi_at_end_deferred_int + dsi_principal;
                if net_cash >= need_with_at_end || net_cash >= fees_now + dsi_unpaid_interest.max(0) + dsi_principal {
                    dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, dsi_at_end_deferred_int, "dsiUnpaidInterestCents")?;
                    dsi_at_end_deferred_int = 0;
                    dsi_at_end_released = true;
                }
            }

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
                        // 2. Per-term fees on bills that are OPEN on or before `eff` (#47!)
                        for (b, &(open_ymd, _)) in bills.iter_mut().zip(bill_dates.iter()) {
                            if remaining <= 0 {
                                break;
                            }
                            if open_ymd > *eff {
                                continue;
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

            let per_term_fees_this_dep: i64 = bill_allocs.iter().map(|a| a.allocated_fees_cents).sum();
            let dated_fees_this_dep = (dep_fees - per_term_fees_this_dep).max(0);
            let mut bill_budget = if is_principal_only {
                // Issue #36 / Loan A6: principal-only payment never satisfies an installment bill
                0i64
            } else {
                // Issue #48: apply interest + principal cash to bills first; dated fees ONLY fill fee-created gaps!
                checked_add_i64(dep_int, dep_prin, "dsiBillBudgetCents")?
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

            for &bi in &bill_order {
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

            if !is_principal_only {
                credit_dated_fee_gaps(
                    *eff,
                    net_cash,
                    dated_fees_this_dep,
                    &bill_rem_before,
                    &bill_order,
                    &mut bills,
                    &bill_dates,
                )?;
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
                held_until_due_date: None,
            });
        }

        // Apply any remaining forgiveness events on or before snapshot (#50: accrues up to fd first!)
        apply_forgiveness_up_to(
            snapshot,
            false,
            &mut forgive_idx,
            &mut int_adj_idx,
            &mut dsi_principal,
            &mut dsi_unpaid_interest,
            &mut dsi_at_end_deferred_int,
            &mut dsi_at_end_released,
            &mut dsi_cursor,
            &mut dsi_bal_mod_idx,
            &mut dsi_wbp_state,
            &mut dsi_stretch_carry,
            &bill_dates,
            &mut total_forgiven_cents,
            &mut paid_off_date,
            &mut dated_fees,
            &mut bills,
            &mut accrual_lines,
        )?;
        apply_re_age_up_to(
            snapshot,
            &mut re_age_idx,
            &mut bills,
            &mut bill_dates,
            &mut deferred_carried_after,
            &mut period_anchor_days,
        )?;

        if snapshot >= dsi_cursor {
            advance_dsi_to(
                snapshot,
                &mut dsi_principal,
                &mut dsi_unpaid_interest,
                &mut dsi_at_end_deferred_int,
                &mut dsi_at_end_released,
                &mut dsi_cursor,
                &mut dsi_bal_mod_idx,
                &mut dsi_wbp_state,
                &mut dsi_stretch_carry,
                &bill_dates,
                &mut accrual_lines,
            )?;
        }
        apply_int_adjs_up_to(
            snapshot,
            &mut int_adj_idx,
            &mut dsi_principal,
            &mut dsi_unpaid_interest,
        )?;
        apply_live_recalc_up_to(
            snapshot,
            false,
            &mut live_recalc_idx,
            &mut live_recalc_occurred,
            dsi_principal,
            &mut bills,
            &bill_dates,
            &mut deferred_carried_after,
            &period_anchor_days,
        )?;
        if dsi_at_end_deferred_int > 0 {
            dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, dsi_at_end_deferred_int, "dsiUnpaidInterestCents")?;
        }
        if dsi_principal > 0 {
            paid_off_date = None;
        }
        dsi_closing_unpaid_interest = dsi_unpaid_interest;
        // Issue #76: emit exact rational carry at snapshot (unless a rate transition occurs exactly on snapshot)
        let has_rate_change_on_snapshot = rate_overrides_m.iter().any(|&(d, _)| d == snapshot);
        dsi_closing_carry = if dsi_principal <= 0 || has_rate_change_on_snapshot {
            None
        } else if input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod {
            dsi_wbp_state.to_carry()
        } else {
            dsi_stretch_carry
        };
    } else if input.billing_model == BillingModel::MonthlyOnBalance {
        // MONTHLY_ON_BALANCE ("flexible amortization", #44, #47-#56, #74, #75, #76, #77):
        // 1. On each due date, charge 1/ppy of annual rate on current principal (using rate at period start,
        //    or split by days per `partialMonths.{periodLength, extraPrincipal}` and per-deposit `extraPrincipalRule`).
        // 2. Payments cover fees, then interest already added, then unpaid principal.
        // 3. Before early-window/regular logic, compare payment against the day's payoff quote (#49, #74):
        //    - covers quote -> charge quote stub (or credit unused days if enabled) and close cleanly
        //    - covers principal but short of quote -> charge fees + stub interest to date, leave shortfall owed
        // 4. Regular payment arriving within `early_payment_window_days` before next due date (with no
        //    earlier unpaid interest/bill) pays that upcoming bill's full monthly interest.
        // 5. Skipped bills add $0 if `WAIVED`, defer to final bill if `AT_END`, or add 1 month otherwise (#51).
        let mut mob_next_bill_idx = onboarding_unpaid_count;
        let mut mob_last_assessed_date = opening_charged_through.unwrap_or(schedule_start);
        while mob_next_bill_idx < bill_dates.len() && bill_dates[mob_next_bill_idx].1 <= mob_last_assessed_date {
            mob_next_bill_idx += 1;
        }
        let mut mob_forgive_idx = 0usize;
        let mut mob_int_adj_idx = 0usize;
        let mut mob_at_end_deferred_int = 0i64;
        let mut mob_at_end_released = false;
        let final_due_date_mob = bill_dates.last().map(|&(_, d)| d);
        // Each entry: (date, principal_delta_cents, split_by_days_for_extra_principal) (#77)
        let mut mob_bal_mod_history: Vec<(Ymd, i64, bool)> = Vec::new();
        let mut mob_paid_off_early = false;
        let mob_period_by_days = input.partial_months.period_length_is_by_days();
        let mob_extra_by_days_default = input.partial_months.extra_principal_is_by_days();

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

        let compute_mob_partial_stub = |from_d: Ymd,
                                        to_d: Ymd,
                                        prin_at_to: i64,
                                        mod_hist: &[(Ymd, i64, bool)],
                                        cap_whole_period: bool,
                                        lines_opt: Option<&mut Vec<AccrualStretchLine>>,
                                        note: &str|
         -> Result<i64, String> {
            if prin_at_to <= 0 || to_d <= from_d {
                return Ok(0);
            }
            let start_rate_m = rate_overrides_m
                .iter()
                .rev()
                .find(|(d, _)| *d <= from_d)
                .map(|(_, r)| *r)
                .unwrap_or(effective_base_rate_m);
            let whole_month_cap = if !mob_period_by_days && cap_whole_period {
                let num = (prin_at_to as i128)
                    .checked_mul(start_rate_m as i128)
                    .ok_or_else(|| "MonthlyOnBalance whole-period cap overflow".to_string())?;
                let den = (ppy_u32 as i128) * 1_000_000i128;
                Some(i128_to_i64_checked(
                    round_rational(num, den, input.rounding_mode),
                    "mobWholePeriodCapCents",
                )?)
            } else {
                None
            };
            // Issue #77: Only split across mid-period balance changes marked `split == true` (`extraPrincipal: BY_DAYS`
            // or deposit `extraPrincipalRule: BY_DAYS`). Mid-period rate changes split iff `periodLength == BY_DAYS`.
            let mid_mods: Vec<(Ymd, i64)> = mod_hist
                .iter()
                .copied()
                .filter(|&(d, a, split)| split && a != 0 && d > from_d && d < to_d)
                .map(|(d, a, _)| (d, a))
                .collect();
            let eff_base_for_stub = if mob_period_by_days { effective_base_rate_m } else { start_rate_m };
            let eff_rates_for_stub: &[(Ymd, i64)] = if mob_period_by_days { &rate_overrides_m } else { &[] };

            if mid_mods.is_empty() {
                let (mut acc, _) = accrue_across_rates_and_anchors(
                    prin_at_to,
                    from_d,
                    to_d,
                    eff_base_for_stub,
                    eff_rates_for_stub,
                    input.convention,
                    input.rounding_mode,
                    Some(effective_first_anchor),
                    &anchor_schedule,
                    ppy_u32,
                    None,
                    Some(note),
                )?;
                if let Some(cap) = whole_month_cap {
                    acc = acc.min(cap);
                }
                if let Some(lines) = lines_opt {
                    lines.push(AccrualStretchLine {
                        from_date: from_d.to_iso(),
                        to_date: to_d.to_iso(),
                        days: days_between_convention(from_d, to_d, input.convention),
                        principal_cents: prin_at_to,
                        annual_rate_bps: (start_rate_m + 50) / 100,
                        annual_rate_pct: Some((start_rate_m as f64) / 10_000.0),
                        convention: input.convention,
                        interest_cents: acc,
                        note: Some(note.to_string()),
                    });
                }
                return Ok(acc);
            }
            let delta_sum: i64 = mid_mods.iter().map(|&(_, a)| a).sum();
            let mut seg_prin = (prin_at_to - delta_sum).max(0);
            let mut seg_cur = from_d;
            let mut total_stub = 0i64;
            let mut lines_mut = lines_opt;
            for (md, amt) in mid_mods {
                if md > seg_cur && seg_prin > 0 {
                    let (acc, _) = accrue_across_rates_and_anchors(
                        seg_prin,
                        seg_cur,
                        md,
                        eff_base_for_stub,
                        eff_rates_for_stub,
                        input.convention,
                        input.rounding_mode,
                        Some(effective_first_anchor),
                        &anchor_schedule,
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
                let (acc, _) = accrue_across_rates_and_anchors(
                    seg_prin,
                    seg_cur,
                    to_d,
                    eff_base_for_stub,
                    eff_rates_for_stub,
                    input.convention,
                    input.rounding_mode,
                    Some(effective_first_anchor),
                    &anchor_schedule,
                    ppy_u32,
                    lines_mut,
                    Some(note),
                )?;
                total_stub = checked_add_i64(total_stub, acc, "mobPartialStubCents")?;
            }
            Ok(total_stub)
        };

        let assess_mob_bill = |bi: usize,
                               prin: i64,
                               unpaid_int: &mut i64,
                               at_end_int: &mut i64,
                               at_end_rel: &mut bool,
                               last_assessed: &mut Ymd,
                               mod_hist: &[(Ymd, i64, bool)],
                               bd_list: &[(Ymd, Ymd)],
                               pa_list: &[u8],
                               lines: &mut Vec<AccrualStretchLine>|
         -> Result<(), String> {
            let due_d = bd_list[bi].1;
            let period_start = *last_assessed;
            let sched_period = (bi.saturating_sub(onboarding_unpaid_count) + 1) as u32;
            let is_skipped = skipped_set.contains(&sched_period);
            let skip_rule = skip_interest_rule_by_period.get(&sched_period).copied();
            if is_skipped && skip_rule == Some(SkipInterestRule::Waived) {
                *last_assessed = due_d;
                return Ok(());
            }
            if prin > 0 {
                let rate_at_start_m = rate_overrides_m
                    .iter()
                    .rev()
                    .find(|(d, _)| *d <= period_start)
                    .map(|(_, r)| *r)
                    .unwrap_or(effective_base_rate_m);
                let has_mid_rate = rate_overrides_m
                    .iter()
                    .any(|&(d, _)| d > period_start && d < due_d);
                let has_split_bal = mod_hist
                    .iter()
                    .any(|&(d, a, split)| split && a != 0 && d > period_start && d < due_d);
                let anchor_for_period = pa_list
                    .get(bi)
                    .copied()
                    .unwrap_or(effective_first_anchor);
                let is_whole_standard_period = if input.payment_frequency == PaymentFrequency::Monthly {
                    period_start.add_months(1, Some(anchor_for_period)) == due_d
                        || period_start.add_months(1, Some(period_start.day)) == due_d
                } else {
                    input.payment_frequency.due_date_for_period(period_start, 1) == due_d
                };

                // Issue #77: honor `periodLength` (odd periods & mid-period rates) independently of `extraPrincipal`!
                let use_by_days =
                    (mob_period_by_days && (has_mid_rate || !is_whole_standard_period)) || has_split_bal;
                let monthly_int = if use_by_days {
                    compute_mob_partial_stub(
                        period_start,
                        due_d,
                        prin,
                        mod_hist,
                        false,
                        Some(lines),
                        "Monthly-on-balance partial-month billing (BY_DAYS)",
                    )?
                } else {
                    // Whole-period billing using rate active at `period_start` (never reaches back into prior month, #56)
                    let num = (prin as i128)
                        .checked_mul(rate_at_start_m as i128)
                        .ok_or_else(|| "MonthlyOnBalance interest overflow".to_string())?;
                    let den = (ppy_u32 as i128) * 1_000_000i128;
                    let mi = i128_to_i64_checked(
                        round_rational(num, den, input.rounding_mode),
                        "mobMonthlyInterestCents",
                    )?;
                    let days = period_start.days_between(due_d).max(0);
                    lines.push(AccrualStretchLine {
                        from_date: period_start.to_iso(),
                        to_date: due_d.to_iso(),
                        days,
                        principal_cents: prin,
                        annual_rate_bps: (rate_at_start_m + 50) / 100,
                        annual_rate_pct: Some((rate_at_start_m as f64) / 10_000.0),
                        convention: DayCountConvention::Thirty360,
                        interest_cents: mi,
                        note: Some("Monthly-on-balance billing".into()),
                    });
                    mi
                };

                if is_skipped && skip_rule == Some(SkipInterestRule::AtEnd) {
                    *at_end_int = checked_add_i64(*at_end_int, monthly_int, "mobAtEndDeferredInt")?;
                } else {
                    *unpaid_int = checked_add_i64(*unpaid_int, monthly_int, "mobUnpaidInterestCents")?;
                }
            }
            *last_assessed = due_d;
            if !*at_end_rel && final_due_date_mob.is_some_and(|fd| due_d >= fd) && *at_end_int > 0 {
                *unpaid_int = checked_add_i64(*unpaid_int, *at_end_int, "mobUnpaidInterestCents")?;
                *at_end_int = 0;
                *at_end_rel = true;
            }
            Ok(())
        };

        let advance_mob_to = |target: Ymd,
                              prin: &mut i64,
                              unpaid_int: &mut i64,
                              at_end_int: &mut i64,
                              at_end_rel: &mut bool,
                              next_bi: &mut usize,
                              last_assessed: &mut Ymd,
                              m_idx: &mut usize,
                              mod_hist: &mut Vec<(Ymd, i64, bool)>,
                              paid_early: bool,
                              bd_list: &[(Ymd, Ymd)],
                              pa_list: &[u8],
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
                    && *next_bi < bd_list.len()
                    && bd_list[*next_bi].1 <= target
                {
                    Some(bd_list[*next_bi].1)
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
                            mod_hist.push((md, actual_delta, mob_extra_by_days_default));
                        }
                    }
                    (None, Some(_)) => {
                        let bi = *next_bi;
                        *next_bi += 1;
                        assess_mob_bill(bi, *prin, unpaid_int, at_end_int, at_end_rel, last_assessed, mod_hist, bd_list, pa_list, lines)?;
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
                                mod_hist.push((md, actual_delta, mob_extra_by_days_default));
                            }
                        } else {
                            let bi = *next_bi;
                            *next_bi += 1;
                            assess_mob_bill(bi, *prin, unpaid_int, at_end_int, at_end_rel, last_assessed, mod_hist, bd_list, pa_list, lines)?;
                        }
                    }
                }
            }
            Ok(())
        };

        // Issue #50: Advance MOB bills & adjustments up to `fd` BEFORE applying forgiveness,
        // include partial-month stub on charge-off (`f_rem`), and carry full `fi` interest credit forward!
        let apply_mob_forgiveness_up_to = |cutoff: Ymd,
                                           strict_before: bool,
                                           f_idx: &mut usize,
                                           a_idx: &mut usize,
                                           prin: &mut i64,
                                           unpaid_int: &mut i64,
                                           at_end_int: &mut i64,
                                           at_end_rel: &mut bool,
                                           next_bi: &mut usize,
                                           last_assessed: &mut Ymd,
                                           m_idx: &mut usize,
                                           mod_hist: &mut Vec<(Ymd, i64, bool)>,
                                           total_forg: &mut i64,
                                           closed: &mut Option<Ymd>,
                                           paid_early: &mut bool,
                                           df_list: &mut [DatedFeeState],
                                           b_list: &mut [ServicingBill],
                                           bd_list: &[(Ymd, Ymd)],
                                           pa_list: &[u8],
                                           lines: &mut Vec<AccrualStretchLine>|
         -> Result<(), String> {
            while *f_idx < forgive_events.len()
                && (if strict_before {
                    forgive_events[*f_idx].0 < cutoff
                } else {
                    forgive_events[*f_idx].0 <= cutoff
                })
            {
                let (fd, _, fp, fi, ff, f_rem) = forgive_events[*f_idx];
                *f_idx += 1;
                advance_mob_to(
                    fd,
                    prin,
                    unpaid_int,
                    at_end_int,
                    at_end_rel,
                    next_bi,
                    last_assessed,
                    m_idx,
                    mod_hist,
                    *paid_early,
                    bd_list,
                    pa_list,
                    lines,
                )?;
                apply_mob_int_adjs_up_to(fd, a_idx, prin, unpaid_int)?;
                if f_rem {
                    if !*paid_early && *prin > 0 && fd > *last_assessed {
                        let has_upcoming = *next_bi < bd_list.len() && fd < bd_list[*next_bi].1;
                        let stub = compute_mob_partial_stub(
                            *last_assessed,
                            fd,
                            *prin,
                            mod_hist,
                            has_upcoming,
                            Some(lines),
                            "Monthly-on-balance partial-month charge-off accrual",
                        )?;
                        *unpaid_int = checked_add_i64(*unpaid_int, stub, "mobChargeOffStub")?;
                        *last_assessed = fd;
                    }
                    if *at_end_int > 0 {
                        *unpaid_int = checked_add_i64(*unpaid_int, *at_end_int, "mobUnpaidInterestCents")?;
                        *at_end_int = 0;
                        *at_end_rel = true;
                    }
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
                        checked_add_i64(*prin, (*unpaid_int).max(0), "totalForgivenCents")?,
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
                    *prin -= df_p;
                    if df_p > 0 {
                        mod_hist.push((fd, -df_p, mob_extra_by_days_default));
                    }
                    let df_i = fi;
                    *unpaid_int = checked_sub_i64(*unpaid_int, df_i, "mobUnpaidInterestCents")?;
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
                    held_until_due_date: None,
                });
                continue;
            }

            // Issue #51: Chronological RE_AGE before this payment
            apply_re_age_up_to(
                *eff,
                &mut re_age_idx,
                &mut bills,
                &mut bill_dates,
                &mut deferred_carried_after,
                &mut period_anchor_days,
            )?;

            apply_mob_forgiveness_up_to(
                *eff,
                true,
                &mut mob_forgive_idx,
                &mut mob_int_adj_idx,
                &mut dsi_principal,
                &mut dsi_unpaid_interest,
                &mut mob_at_end_deferred_int,
                &mut mob_at_end_released,
                &mut mob_next_bill_idx,
                &mut mob_last_assessed_date,
                &mut dsi_bal_mod_idx,
                &mut mob_bal_mod_history,
                &mut total_forgiven_cents,
                &mut paid_off_date,
                &mut mob_paid_off_early,
                &mut dated_fees,
                &mut bills,
                &bill_dates,
                &period_anchor_days,
                &mut accrual_lines,
            )?;

            apply_live_recalc_up_to(
                *eff,
                true,
                &mut live_recalc_idx,
                &mut live_recalc_occurred,
                dsi_principal,
                &mut bills,
                &bill_dates,
                &mut deferred_carried_after,
                &period_anchor_days,
            )?;

            // Issue #75.3: Honor `earlyInstallments: ON_DUE_DATE` in MONTHLY_ON_BALANCE too!
            let mut mob_eff = *eff;
            if input.early_installments == EarlyInstallmentRule::OnDueDate && dep.apply_to.is_empty() {
                if let Some((bi, _)) = bills.iter().enumerate().find(|(_, b)| b.remaining_due_cents > 0) {
                    let next_due = bill_dates[bi].1;
                    if *eff < next_due && net_cash <= bills[bi].remaining_due_cents {
                        if next_due <= snapshot {
                            mob_eff = next_due;
                        } else {
                            held_early_payments_cents = checked_add_i64(
                                held_early_payments_cents,
                                net_cash,
                                "heldEarlyPaymentsCents",
                            )?;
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
                                applied_as_of_snapshot: false,
                                held_until_due_date: Some(next_due.to_iso()),
                            });
                            continue;
                        }
                    }
                }
            }

            advance_mob_to(
                mob_eff,
                &mut dsi_principal,
                &mut dsi_unpaid_interest,
                &mut mob_at_end_deferred_int,
                &mut mob_at_end_released,
                &mut mob_next_bill_idx,
                &mut mob_last_assessed_date,
                &mut dsi_bal_mod_idx,
                &mut mob_bal_mod_history,
                mob_paid_off_early,
                &bill_dates,
                &period_anchor_days,
                &mut accrual_lines,
            )?;
            apply_mob_int_adjs_up_to(
                mob_eff,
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

            // Issue #49, #56, #74: Always check payment against the day's payoff quote BEFORE early-window/regular logic!
            let mut mob_unused_credit_applied_this_dep = 0i64;
            if !is_principal_only && !mob_paid_off_early && dsi_principal > 0 {
                let mut fees_due_now = 0i64;
                for df in &dated_fees {
                    if df.effective_date <= mob_eff && df.waived_date.is_none_or(|w| mob_eff < w) {
                        fees_due_now = checked_add_i64(
                            fees_due_now,
                            (df.amount_cents - df.paid_cents).max(0),
                            "mobFeesDueNow",
                        )?;
                    }
                }
                for (b, &(open_y, _)) in bills.iter().zip(bill_dates.iter()) {
                    if open_y <= mob_eff {
                        fees_due_now = checked_add_i64(
                            fees_due_now,
                            (b.scheduled_fees_cents - b.paid_fees_cents).max(0),
                            "mobFeesDueNow",
                        )?;
                    }
                }

                let has_upcoming_bill = mob_next_bill_idx < bill_dates.len() && mob_eff < bill_dates[mob_next_bill_idx].1;
                let stub_preview = if mob_eff > mob_last_assessed_date {
                    compute_mob_partial_stub(
                        mob_last_assessed_date,
                        mob_eff,
                        dsi_principal,
                        &mob_bal_mod_history,
                        has_upcoming_bill,
                        None,
                        "Monthly-on-balance partial-month payoff accrual",
                    )?
                } else if input.credit_unused_days_on_payoff && mob_eff < mob_last_assessed_date {
                    // Issue #56 & #74: refund unused days already paid inside an early-payment window
                    -compute_mob_partial_stub(
                        mob_eff,
                        mob_last_assessed_date,
                        dsi_principal,
                        &mob_bal_mod_history,
                        false,
                        None,
                        "Monthly-on-balance unused-day payoff credit",
                    )?
                } else {
                    0
                };
                let quote_int_with_stub = checked_add_i64(
                    checked_add_i64(dsi_unpaid_interest, mob_at_end_deferred_int, "mobPayoffNeed")?,
                    stub_preview,
                    "mobPayoffNeed",
                )?;
                let effective_prin_for_payoff = if quote_int_with_stub < 0 && input.credit_unused_days_on_payoff && stub_preview < 0 {
                    (dsi_principal + quote_int_with_stub).max(0)
                } else {
                    dsi_principal
                };
                let full_payoff_needed = checked_add_i64(
                    checked_add_i64(fees_due_now, quote_int_with_stub.max(0), "mobPayoffNeed")?,
                    effective_prin_for_payoff,
                    "mobPayoffNeed",
                )?;

                let mut settled_as_payoff_or_near_payoff = false;
                if net_cash >= full_payoff_needed {
                    if stub_preview > 0 {
                        let stub = compute_mob_partial_stub(
                            mob_last_assessed_date,
                            mob_eff,
                            dsi_principal,
                            &mob_bal_mod_history,
                            has_upcoming_bill,
                            Some(&mut accrual_lines),
                            "Monthly-on-balance partial-month payoff accrual",
                        )?;
                        dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, stub, "mobUnpaidInterestCents")?;
                    } else if stub_preview < 0 {
                        // Issue #74: credit unused days on payoff as an interest credit so totalPaidPrincipal
                        // repays 100% of principal and totalPaidInterest nets out the credit cleanly!
                        let credit = -stub_preview;
                        unused_interest_credit_cents = checked_add_i64(
                            unused_interest_credit_cents,
                            credit,
                            "unusedInterestCreditCents",
                        )?;
                        let off_unpaid = credit.min(dsi_unpaid_interest.max(0));
                        dsi_unpaid_interest -= off_unpaid;
                        mob_unused_credit_applied_this_dep = credit - off_unpaid;
                    }
                    if mob_at_end_deferred_int > 0 {
                        dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, mob_at_end_deferred_int, "mobUnpaidInterestCents")?;
                        mob_at_end_deferred_int = 0;
                        mob_at_end_released = true;
                    }
                    mob_last_assessed_date = mob_eff;
                    mob_paid_off_early = true;
                    settled_as_payoff_or_near_payoff = true;
                } else if net_cash >= dsi_principal {
                    // Issue #49 Rule 2 (near-payoff): covers principal but short of full quote ->
                    // accrue stub interest to mob_eff and leave exact shortfall owed without closing!
                    if stub_preview > 0 {
                        let stub = compute_mob_partial_stub(
                            mob_last_assessed_date,
                            mob_eff,
                            dsi_principal,
                            &mob_bal_mod_history,
                            has_upcoming_bill,
                            Some(&mut accrual_lines),
                            "Monthly-on-balance partial-month near-payoff accrual",
                        )?;
                        dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, stub, "mobUnpaidInterestCents")?;
                    }
                    mob_last_assessed_date = mob_eff;
                    settled_as_payoff_or_near_payoff = true;
                }

                // Rule 3: regular payment arriving shortly before its due date pays that bill's interest in full
                if !settled_as_payoff_or_near_payoff {
                    let dep_early_window = dep.early_payment_window_days.unwrap_or(early_window_days);
                    let next_due_opt = if mob_next_bill_idx < bills.len() {
                        Some(bill_dates[mob_next_bill_idx].1)
                    } else {
                        None
                    };
                    let days_early = next_due_opt.map(|nd| mob_eff.days_between(nd)).unwrap_or(0);
                    let in_early_window = next_due_opt.is_some()
                        && dep_early_window > 0
                        && days_early > 0
                        && days_early <= dep_early_window as i64;
                    if in_early_window {
                        let has_unpaid_past_or_current_bill = bills
                            .iter()
                            .zip(bill_dates.iter())
                            .any(|(b, &(_, dy))| dy <= mob_eff && b.remaining_due_cents > 0);
                        if dsi_unpaid_interest <= 0 && !has_unpaid_past_or_current_bill {
                            let bi = mob_next_bill_idx;
                            mob_next_bill_idx += 1;
                            assess_mob_bill(
                                bi,
                                dsi_principal,
                                &mut dsi_unpaid_interest,
                                &mut mob_at_end_deferred_int,
                                &mut mob_at_end_released,
                                &mut mob_last_assessed_date,
                                &mob_bal_mod_history,
                                &bill_dates,
                                &period_anchor_days,
                                &mut accrual_lines,
                            )?;
                        }
                    }
                }
            }

            let loan_prin_before = dsi_principal;
            let bill_rem_before: Vec<i64> = bills.iter().map(|b| b.remaining_due_cents).collect();
            let mut remaining = net_cash;
            let mut dep_fees = 0i64;
            let mut dep_int = 0i64;
            let mut dep_prin = 0i64;
            let mut touched: Vec<u32> = Vec::new();
            let mut bill_allocs: Vec<DepositBillAllocation> = Vec::new();
            let dep_split_by_days = dep
                .extra_principal_rule
                .map(|r| r == PartialMonthMode::ByDays)
                .unwrap_or(mob_extra_by_days_default);

            if mob_unused_credit_applied_this_dep > 0 {
                // Issue #74: credit refunded unused interest so principal gets full repayment while net cash balances!
                let credit_for_prin = mob_unused_credit_applied_this_dep.min(dsi_principal);
                dep_int = checked_sub_i64(dep_int, credit_for_prin, "depositInterestCreditCents")?;
                remaining = checked_add_i64(remaining, credit_for_prin, "mobPayoffCreditBudget")?;
            }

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
                            if df.effective_date > mob_eff || df.waived_date.is_some_and(|wd| mob_eff >= wd) {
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
                        // Issue #47: Never collect a perTermFees fee before its bill opens (`open_ymd > mob_eff`)
                        for (b, &(open_ymd, _)) in bills.iter_mut().zip(bill_dates.iter()) {
                            if remaining <= 0 {
                                break;
                            }
                            if open_ymd > mob_eff {
                                continue;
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
                                    effective_date: mob_eff.to_iso(),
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
                            mob_bal_mod_history.push((mob_eff, -pp, dep_split_by_days));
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

            let per_term_fees_this_dep: i64 = bill_allocs.iter().map(|a| a.allocated_fees_cents).sum();
            let dated_fees_this_dep = (dep_fees - per_term_fees_this_dep).max(0);
            let mut bill_budget = if is_principal_only {
                0i64
            } else {
                checked_add_i64(dep_int, dep_prin, "mobBillBudgetCents")?.max(0)
            };

            let paid_on = mob_eff.to_iso();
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
                _ => bills_covered(&bills, &bill_dates, mob_eff, dep_excess_to_prin),
            };

            for &bi in &bill_order {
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

            if !is_principal_only {
                credit_dated_fee_gaps(
                    mob_eff,
                    net_cash,
                    dated_fees_this_dep,
                    &bill_rem_before,
                    &bill_order,
                    &mut bills,
                    &bill_dates,
                )?;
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
                if df.effective_date <= mob_eff && df.waived_date.is_none_or(|w| mob_eff < w) {
                    fees_still_unpaid += (df.amount_cents - df.paid_cents).max(0);
                }
            }
            for (b, &(open_y, _)) in bills.iter().zip(bill_dates.iter()) {
                if open_y <= mob_eff {
                    fees_still_unpaid += (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                }
            }
            if dsi_principal == 0
                && dsi_unpaid_interest <= 0
                && mob_at_end_deferred_int == 0
                && fees_still_unpaid == 0
                && paid_off_date.is_none()
            {
                paid_off_date = Some(mob_eff);
                mob_paid_off_early = true;
            }

            deposit_traces.push(DepositAllocationTrace {
                deposit_id: dep.id.clone(),
                effective_date: mob_eff.to_iso(),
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
                held_until_due_date: None,
            });
        }

        // Remaining RE_AGE events up to snapshot (#51)
        apply_re_age_up_to(
            snapshot,
            &mut re_age_idx,
            &mut bills,
            &mut bill_dates,
            &mut deferred_carried_after,
            &mut period_anchor_days,
        )?;

        // Remaining forgiveness events up to snapshot (#50)
        apply_mob_forgiveness_up_to(
            snapshot,
            false,
            &mut mob_forgive_idx,
            &mut mob_int_adj_idx,
            &mut dsi_principal,
            &mut dsi_unpaid_interest,
            &mut mob_at_end_deferred_int,
            &mut mob_at_end_released,
            &mut mob_next_bill_idx,
            &mut mob_last_assessed_date,
            &mut dsi_bal_mod_idx,
            &mut mob_bal_mod_history,
            &mut total_forgiven_cents,
            &mut paid_off_date,
            &mut mob_paid_off_early,
            &mut dated_fees,
            &mut bills,
            &bill_dates,
            &period_anchor_days,
            &mut accrual_lines,
        )?;

        // Advance remaining due dates and balance modifications up to snapshot
        advance_mob_to(
            snapshot,
            &mut dsi_principal,
            &mut dsi_unpaid_interest,
            &mut mob_at_end_deferred_int,
            &mut mob_at_end_released,
            &mut mob_next_bill_idx,
            &mut mob_last_assessed_date,
            &mut dsi_bal_mod_idx,
            &mut mob_bal_mod_history,
            mob_paid_off_early,
            &bill_dates,
            &period_anchor_days,
            &mut accrual_lines,
        )?;
        apply_mob_int_adjs_up_to(
            snapshot,
            &mut mob_int_adj_idx,
            &mut dsi_principal,
            &mut dsi_unpaid_interest,
        )?;
        apply_live_recalc_up_to(
            snapshot,
            false,
            &mut live_recalc_idx,
            &mut live_recalc_occurred,
            dsi_principal,
            &mut bills,
            &bill_dates,
            &mut deferred_carried_after,
            &period_anchor_days,
        )?;

        // Capture billed unpaid interest BEFORE adding snapshot partial-month stub (for clean closingSnapshot handoff, #52)
        mob_closing_last_assessed = Some(mob_last_assessed_date);
        mob_closing_billed_unpaid_interest = dsi_unpaid_interest;

        // Rule 5: Partial-month payoff accrual (or unused-day payoff credit, #74) from last assessed due date to snapshot (#37, #56, #74, #76)
        if !mob_paid_off_early && dsi_principal > 0 {
            if snapshot > mob_last_assessed_date {
                let has_upcoming_bill = mob_next_bill_idx < bill_dates.len() && snapshot < bill_dates[mob_next_bill_idx].1;
                let stub = compute_mob_partial_stub(
                    mob_last_assessed_date,
                    snapshot,
                    dsi_principal,
                    &mob_bal_mod_history,
                    has_upcoming_bill,
                    Some(&mut accrual_lines),
                    "Monthly-on-balance partial-month payoff accrual",
                )?;
                mob_closing_stub_interest = stub;
                dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, stub, "mobPayoffStubCents")?;
            } else if input.credit_unused_days_on_payoff && snapshot < mob_last_assessed_date {
                let credit = compute_mob_partial_stub(
                    snapshot,
                    mob_last_assessed_date,
                    dsi_principal,
                    &mob_bal_mod_history,
                    false,
                    Some(&mut accrual_lines),
                    "Monthly-on-balance unused-day payoff credit",
                )?;
                unused_interest_credit_cents = checked_add_i64(
                    unused_interest_credit_cents,
                    credit,
                    "unusedInterestCreditCents",
                )?;
            }
        }
        if mob_at_end_deferred_int > 0 {
            dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, mob_at_end_deferred_int, "mobPayoffAtEndCents")?;
        }
        if dsi_principal > 0 {
            paid_off_date = None;
        }
    } else {
        // AMORTIZED (scheduled-interest) model with:
        // - Chronological running_loan_principal across balance mods (#31)
        // - Payment-date LIFO / EQUAL_DISTRIBUTION / convertExcessToPrincipal (#29, #31)
        // - Payment-date early payoff & near-payoff settlement (#30, #49)
        // - Vertical ALL_DUE_BILLS waterfall & principal-only applyTo (#36)
        // - Dated fees (#33, #48), forgiveness & interest adjustments (#40, #50), chronological RE_AGE (#51)
        let mut running_loan_principal = initial_balance;
        let mut am_mod_idx = 0usize;
        let mut am_forgive_idx = 0usize;
        let mut am_int_adj_idx = 0usize;
        let mut total_paid_prin_running = 0i64;
        // Positive = credit reducing future interest (from FORGIVE or negative interestAdjustments);
        // Negative = extra debit owed (handled via amort_opening_int_remaining)
        let mut amort_unapplied_int_credit = if amort_opening_int_remaining < 0 {
            let c = -amort_opening_int_remaining;
            amort_opening_int_remaining = 0;
            c
        } else {
            0i64
        };
        let mut amort_post_near_payoff: Option<(Ymd, i64, i64)> = None;

        let apply_amort_int_adjs_up_to = |up_to: Ymd,
                                          a_idx: &mut usize,
                                          open_int_rem: &mut i64,
                                          int_credit: &mut i64,
                                          running_prin: &mut i64,
                                          post_np: &mut Option<(Ymd, i64, i64)>|
         -> Result<(), String> {
            while *a_idx < parsed_int_adjs.len() && parsed_int_adjs[*a_idx].0 <= up_to {
                let (_, _, adj) = parsed_int_adjs[*a_idx];
                *a_idx += 1;
                if let Some((_, np_prin, np_int)) = post_np.as_mut() {
                    *np_int = checked_add_i64(*np_int, adj.amount_cents, "amortIntAdjCents")?;
                    if input.interest_adjustment_credit_to_principal && *np_int < 0 {
                        let spill = (-*np_int).min(*np_prin);
                        *np_prin -= spill;
                        *running_prin = *np_prin;
                        *np_int += spill;
                    }
                } else if adj.amount_cents < 0 {
                    let credit = -adj.amount_cents;
                    let off_open = credit.min(*open_int_rem);
                    *open_int_rem -= off_open;
                    let rem_credit = credit - off_open;
                    if rem_credit > 0 {
                        if input.interest_adjustment_credit_to_principal {
                            let spill = rem_credit.min(*running_prin);
                            *running_prin -= spill;
                            *int_credit = checked_add_i64(*int_credit, rem_credit - spill, "amortIntCredit")?;
                        } else {
                            *int_credit = checked_add_i64(*int_credit, rem_credit, "amortIntCredit")?;
                        }
                    }
                } else if adj.amount_cents > 0 {
                    let off_credit = adj.amount_cents.min(*int_credit);
                    *int_credit -= off_credit;
                    *open_int_rem = checked_add_i64(*open_int_rem, adj.amount_cents - off_credit, "amortOpenInt")?;
                }
            }
            Ok(())
        };

        let apply_amort_forgive_up_to = |up_to: Ymd,
                                         strict_before: bool,
                                         f_idx: &mut usize,
                                         a_idx: &mut usize,
                                         running_prin: &mut i64,
                                         total_paid_prin_r: i64,
                                         open_int_rem: &mut i64,
                                         forg_prin: &mut i64,
                                         forg_int: &mut i64,
                                         int_credit: &mut i64,
                                         tot_forg: &mut i64,
                                         am_paid: &mut bool,
                                         po_date: &mut Option<Ymd>,
                                         post_np: &mut Option<(Ymd, i64, i64)>,
                                         bills_ref: &mut [ServicingBill],
                                         bd_list: &[(Ymd, Ymd)],
                                         dc_list: &[i64],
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
                apply_amort_int_adjs_up_to(fd, a_idx, open_int_rem, int_credit, running_prin, post_np)?;
                if f_rem {
                    let (q_prin, q_int, q_total) = if let Some((np_d, np_p, np_i)) = *post_np {
                        let stub = if fd > np_d && np_p > 0 {
                            accrue_across_rates_and_anchors(
                                np_p,
                                np_d,
                                fd,
                                effective_base_rate_m,
                                &rate_overrides_m,
                                input.convention,
                                input.rounding_mode,
                                Some(effective_first_anchor),
                                &anchor_schedule,
                                ppy_u32,
                                None,
                                None,
                            )?
                            .0
                        } else {
                            0
                        };
                        let ui = checked_add_i64(np_i, stub, "forgivenInterest")?.max(0);
                        let mut uf = 0i64;
                        for df in df_list.iter() {
                            if df.effective_date <= fd && df.waived_date.is_none_or(|w| fd < w) {
                                uf = checked_add_i64(uf, (df.amount_cents - df.paid_cents).max(0), "forgivenFees")?;
                            }
                        }
                        (np_p, ui, checked_add_i64(checked_add_i64(np_p, ui, "tf")?, uf, "tf")?)
                    } else {
                        let q = compute_amortized_payoff_as_of(
                            fd,
                            schedule_start,
                            opening_charged_through,
                            initial_balance,
                            *open_int_rem,
                            &bal_mods_as_of_snapshot,
                            total_paid_prin_r,
                            *forg_prin,
                            *int_credit,
                            bills_ref,
                            bd_list,
                            dc_list,
                            df_list,
                            effective_base_rate_m,
                            &rate_overrides_m,
                            input.convention,
                            input.rounding_mode,
                            effective_first_anchor,
                            &anchor_schedule,
                            ppy_u32,
                            None,
                        )?;
                        (q.effective_rem_prin, q.total_unpaid_interest, q.payoff_total)
                    };
                    *forg_prin = checked_add_i64(*forg_prin, q_prin, "forgivenPrincipal")?;
                    *forg_int = checked_add_i64(*forg_int, q_int, "forgivenInterest")?;
                    *tot_forg = checked_add_i64(*tot_forg, q_total, "totalForgivenCents")?;
                    *running_prin = 0;
                    *open_int_rem = 0;
                    *int_credit = 0;
                    *post_np = None;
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
                    if let Some((_, np_prin, np_int)) = post_np.as_mut() {
                        *np_prin = (*np_prin - df_p).max(0);
                        *np_int = checked_sub_i64(*np_int, fi, "amortNpInt")?;
                    } else if fi > 0 {
                        let off_open = fi.min(*open_int_rem);
                        *open_int_rem -= off_open;
                        let rem_fi = fi - off_open;
                        if rem_fi > 0 {
                            *int_credit = checked_add_i64(*int_credit, rem_fi, "amortIntCredit")?;
                        }
                    }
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
            // Apply any forgiveness / adjustments / RE_AGE strictly before `eff`
            if *eff <= snapshot {
                apply_re_age_up_to(
                    *eff,
                    &mut re_age_idx,
                    &mut bills,
                    &mut bill_dates,
                    &mut deferred_carried_after,
                    &mut period_anchor_days,
                )?;
                apply_amort_forgive_up_to(
                    *eff,
                    true,
                    &mut am_forgive_idx,
                    &mut am_int_adj_idx,
                    &mut running_loan_principal,
                    total_paid_prin_running,
                    &mut amort_opening_int_remaining,
                    &mut amort_forgiven_prin,
                    &mut amort_forgiven_int,
                    &mut amort_unapplied_int_credit,
                    &mut total_forgiven_cents,
                    &mut amort_paid_off,
                    &mut paid_off_date,
                    &mut amort_post_near_payoff,
                    &mut bills,
                    &bill_dates,
                    &deferred_carried_after,
                    &mut dated_fees,
                )?;
                apply_amort_int_adjs_up_to(
                    *eff,
                    &mut am_int_adj_idx,
                    &mut amort_opening_int_remaining,
                    &mut amort_unapplied_int_credit,
                    &mut running_loan_principal,
                    &mut amort_post_near_payoff,
                )?;
                apply_live_recalc_up_to(
                    *eff,
                    true,
                    &mut live_recalc_idx,
                    &mut live_recalc_occurred,
                    running_loan_principal,
                    &mut bills,
                    &bill_dates,
                    &mut deferred_carried_after,
                    &period_anchor_days,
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
                    if let Some((_, np_prin, _)) = amort_post_near_payoff.as_mut() {
                        *np_prin = checked_add_i64(*np_prin, amt, "amortNpPrin")?.max(0);
                    }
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
                    held_until_due_date: None,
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

            // Issue #75.3: Honor `earlyInstallments: ON_DUE_DATE` in AMORTIZED too!
            let mut am_eff = *eff;
            if input.early_installments == EarlyInstallmentRule::OnDueDate && dep.apply_to.is_empty() {
                if let Some((bi, _)) = bills.iter().enumerate().find(|(_, b)| b.remaining_due_cents > 0) {
                    let next_due = bill_dates[bi].1;
                    if *eff < next_due && net_cash <= bills[bi].remaining_due_cents {
                        if next_due <= snapshot {
                            am_eff = next_due;
                        } else {
                            held_early_payments_cents = checked_add_i64(
                                held_early_payments_cents,
                                net_cash,
                                "heldEarlyPaymentsCents",
                            )?;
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
                                applied_as_of_snapshot: false,
                                held_until_due_date: Some(next_due.to_iso()),
                            });
                            continue;
                        }
                    }
                }
            }
            let eff = &am_eff;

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
                    held_until_due_date: None,
                });
                continue;
            }

            // Issue #49: If already in post-near-payoff residual mode, settle remaining shortfall directly
            if let Some((np_d, mut np_prin, mut np_int)) = amort_post_near_payoff {
                if *eff > np_d && np_prin > 0 {
                    let (acc, _) = accrue_across_rates_and_anchors(
                        np_prin,
                        np_d,
                        *eff,
                        effective_base_rate_m,
                        &rate_overrides_m,
                        input.convention,
                        input.rounding_mode,
                        Some(effective_first_anchor),
                        &anchor_schedule,
                        ppy_u32,
                        Some(&mut accrual_lines),
                        Some("Amortized post-near-payoff accrual"),
                    )?;
                    np_int = checked_add_i64(np_int, acc, "amortNpInt")?;
                }
                let mut remaining = net_cash;
                let mut dep_fees = 0i64;
                let mut dep_int = 0i64;
                let mut dep_prin = 0i64;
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
                                if df.effective_date <= *eff && df.waived_date.is_none_or(|w| *eff < w) {
                                    let u = (df.amount_cents - df.paid_cents).max(0);
                                    let pf = remaining.min(u);
                                    if pf > 0 {
                                        remaining -= pf;
                                        df.paid_cents = checked_add_i64(df.paid_cents, pf, "datedFeePaidCents")?;
                                        df.paid_by.push(dep.id.clone());
                                        dep_fees = checked_add_i64(dep_fees, pf, "depositFeesCents")?;
                                    }
                                }
                            }
                        }
                        "INTEREST" => {
                            let pi = remaining.min(np_int.max(0));
                            np_int -= pi;
                            remaining -= pi;
                            dep_int = checked_add_i64(dep_int, pi, "depositInterestCents")?;
                        }
                        "PRINCIPAL" => {
                            let pp = remaining.min(np_prin);
                            np_prin -= pp;
                            remaining -= pp;
                            dep_prin = checked_add_i64(dep_prin, pp, "depositPrincipalCents")?;
                        }
                        _ => {}
                    }
                }
                total_paid_prin_running =
                    checked_add_i64(total_paid_prin_running, dep_prin, "totalPaidPrincipalCents")?;
                running_loan_principal = np_prin;
                total_overpayment_cents =
                    checked_add_i64(total_overpayment_cents, remaining, "unallocatedOverpaymentCents")?;
                let mut fees_left = 0i64;
                for df in &dated_fees {
                    if df.effective_date <= *eff && df.waived_date.is_none_or(|w| *eff < w) {
                        fees_left += (df.amount_cents - df.paid_cents).max(0);
                    }
                }
                if np_prin == 0 && np_int <= 0 && fees_left == 0 {
                    amort_paid_off = true;
                    paid_off_date = Some(*eff);
                    amort_post_near_payoff = None;
                    for b in &mut bills {
                        b.remaining_due_cents = 0;
                        b.days_past_due = 0;
                        b.status = "PAID".into();
                    }
                } else {
                    amort_post_near_payoff = Some((*eff, np_prin, np_int));
                }
                deposit_traces.push(DepositAllocationTrace {
                    deposit_id: dep.id.clone(),
                    effective_date: eff.to_iso(),
                    channel: dep.channel.clone(),
                    note: dep.note.clone(),
                    gross_amount_cents: dep.amount_cents,
                    refunded_cents: refunded_as_of,
                    net_applied_cents: net_cash - remaining,
                    excess_to_principal_cents: 0,
                    unallocated_excess_cents: remaining,
                    allocated_fees_cents: dep_fees,
                    allocated_interest_cents: dep_int,
                    allocated_principal_cents: dep_prin,
                    loan_principal_before_cents: loan_prin_before,
                    loan_principal_after_cents: running_loan_principal,
                    bills_touched: Vec::new(),
                    bill_allocations: Vec::new(),
                    refunds: active_refunds_as_of,
                    active: dep.active && !returned_as_of,
                    applied_as_of_snapshot: true,
                    held_until_due_date: None,
                });
                continue;
            }

            // Issue #30 & #49: Check payment-date payoff quote BEFORE spreading over future bills!
            let payoff_on_eff = compute_amortized_payoff_as_of(
                *eff,
                schedule_start,
                opening_charged_through,
                initial_balance,
                amort_opening_int_remaining,
                &bal_mods_as_of_snapshot,
                total_paid_prin_running,
                amort_forgiven_prin,
                amort_unapplied_int_credit,
                &bills,
                &bill_dates,
                &deferred_carried_after,
                &dated_fees,
                effective_base_rate_m,
                &rate_overrides_m,
                input.convention,
                input.rounding_mode,
                effective_first_anchor,
                &anchor_schedule,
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
                amort_unapplied_int_credit = 0;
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
                    held_until_due_date: None,
                });
                continue;
            }

            // Issue #49 Rule 2 (near-payoff on AMORTIZED): payment covers principal but is short of full payoff quote.
            // Collect fees and interest accrued through `*eff` first, apply remainder to principal, and carry exact shortfall forward!
            if !is_principal_only
                && payoff_on_eff.effective_rem_prin > 0
                && net_cash >= payoff_on_eff.effective_rem_prin
                && net_cash < payoff_on_eff.payoff_total
            {
                let mut remaining = net_cash;
                let mut dep_fees = 0i64;
                let mut touched: Vec<u32> = Vec::new();
                let mut bill_allocs: Vec<DepositBillAllocation> = Vec::new();
                for df in &mut dated_fees {
                    if remaining <= 0 {
                        break;
                    }
                    if df.effective_date <= *eff && df.waived_date.is_none_or(|w| *eff < w) {
                        let u = (df.amount_cents - df.paid_cents).max(0);
                        let pf = remaining.min(u);
                        if pf > 0 {
                            remaining -= pf;
                            df.paid_cents = checked_add_i64(df.paid_cents, pf, "datedFeePaidCents")?;
                            df.paid_by.push(dep.id.clone());
                            dep_fees = checked_add_i64(dep_fees, pf, "depositFeesCents")?;
                        }
                    }
                }
                for (b, &(_, due_y)) in bills.iter_mut().zip(bill_dates.iter()) {
                    if remaining <= 0 {
                        break;
                    }
                    if due_y <= *eff {
                        let u = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                        let pf = remaining.min(u);
                        if pf > 0 {
                            remaining -= pf;
                            b.paid_fees_cents = checked_add_i64(b.paid_fees_cents, pf, "paidFeesCents")?;
                            b.total_paid_cents = checked_add_i64(b.total_paid_cents, pf, "billTotalPaidCents")?;
                            b.remaining_due_cents = (b.remaining_due_cents - pf).max(0);
                            dep_fees = checked_add_i64(dep_fees, pf, "depositFeesCents")?;
                            touched.push(b.bill_no);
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
                let dep_int = remaining.min(payoff_on_eff.total_unpaid_interest);
                remaining -= dep_int;
                let rem_int_after = (payoff_on_eff.total_unpaid_interest - dep_int).max(0);
                let dep_prin = remaining.min(payoff_on_eff.effective_rem_prin);
                remaining -= dep_prin;
                let rem_prin_after = (payoff_on_eff.effective_rem_prin - dep_prin).max(0);
                amort_opening_int_remaining = 0;
                amort_unapplied_int_credit = 0;
                total_paid_prin_running =
                    checked_add_i64(total_paid_prin_running, dep_prin, "totalPaidPrincipalCents")?;
                running_loan_principal = rem_prin_after;
                amort_post_near_payoff = Some((*eff, rem_prin_after, rem_int_after));
                accrual_lines.push(AccrualStretchLine {
                    from_date: eff.to_iso(),
                    to_date: eff.to_iso(),
                    days: 0,
                    principal_cents: rem_prin_after,
                    annual_rate_bps: (rate_timeline.effective_rate_at(*eff) + 50) / 100,
                    annual_rate_pct: Some((rate_timeline.effective_rate_at(*eff) as f64) / 10_000.0),
                    convention: input.convention,
                    interest_cents: 0,
                    note: Some("Amortized near-payoff settlement".into()),
                });

                // Issue #73.1: Spread near-payoff interest & principal onto due bills so paid/remaining stay conserved!
                let mut rem_int_for_bills = dep_int;
                let mut rem_prin_for_bills = dep_prin;
                for (b, &(_, due_y)) in bills.iter_mut().zip(bill_dates.iter()) {
                    if due_y > *eff || b.remaining_due_cents <= 0 {
                        continue;
                    }
                    let i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                    let pi = rem_int_for_bills.min(i_rem).min(b.remaining_due_cents);
                    rem_int_for_bills -= pi;
                    let rem_after_i = (b.remaining_due_cents - pi).max(0);
                    let p_rem = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                    let pp = rem_prin_for_bills.min(p_rem).min(rem_after_i);
                    rem_prin_for_bills -= pp;
                    let spent = checked_add_i64(pi, pp, "nearPayoffBillSpent")?;
                    if spent > 0 {
                        b.paid_interest_cents = checked_add_i64(b.paid_interest_cents, pi, "paidInterestCents")?;
                        b.paid_principal_cents = checked_add_i64(b.paid_principal_cents, pp, "paidPrincipalCents")?;
                        b.total_paid_cents = checked_add_i64(b.total_paid_cents, spent, "billTotalPaidCents")?;
                        b.remaining_due_cents = (b.remaining_due_cents - spent).max(0);
                        if let Some(last_s) = b.payments.last_mut().filter(|s| s.deposit_id == dep.id) {
                            last_s.allocated_interest_cents =
                                checked_add_i64(last_s.allocated_interest_cents, pi, "sliceInt")?;
                            last_s.allocated_principal_cents =
                                checked_add_i64(last_s.allocated_principal_cents, pp, "slicePrin")?;
                            last_s.total_cents = checked_add_i64(last_s.total_cents, spent, "sliceTot")?;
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
                        if let Some(ex) = bill_allocs.iter_mut().find(|a| a.bill_no == b.bill_no) {
                            ex.allocated_interest_cents =
                                checked_add_i64(ex.allocated_interest_cents, pi, "baInt")?;
                            ex.allocated_principal_cents =
                                checked_add_i64(ex.allocated_principal_cents, pp, "baPrin")?;
                            ex.total_cents = checked_add_i64(ex.total_cents, spent, "baTot")?;
                            ex.bill_remaining_after_cents = b.remaining_due_cents;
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
                    if b.remaining_due_cents == 0 {
                        b.days_past_due = 0;
                        b.status = "PAID".into();
                    }
                }

                deposit_traces.push(DepositAllocationTrace {
                    deposit_id: dep.id.clone(),
                    effective_date: eff.to_iso(),
                    channel: dep.channel.clone(),
                    note: dep.note.clone(),
                    gross_amount_cents: dep.amount_cents,
                    refunded_cents: refunded_as_of,
                    net_applied_cents: net_cash - remaining,
                    excess_to_principal_cents: 0,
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
                    held_until_due_date: None,
                });
                continue;
            }

            let bill_rem_before: Vec<i64> = bills.iter().map(|b| b.remaining_due_cents).collect();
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
                    held_until_due_date: None,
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
                // Issue #50: apply any unapplied interest credit (FORGIVE / negative interestAdjustment) to target bills' interest!
                if amort_unapplied_int_credit > 0 {
                    for &bi in &due_indices {
                        if amort_unapplied_int_credit <= 0 {
                            break;
                        }
                        let b = &mut bills[bi];
                        let i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                        let credit = amort_unapplied_int_credit.min(i_rem);
                        if credit > 0 {
                            b.scheduled_interest_cents -= credit;
                            b.scheduled_principal_cents =
                                checked_add_i64(b.scheduled_principal_cents, credit, "schedPrin")?;
                            amort_unapplied_int_credit -= credit;
                        }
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
                credit_dated_fee_gaps(
                    *eff,
                    net_cash,
                    dated_fees_paid_before_bills,
                    &bill_rem_before,
                    &due_indices,
                    &mut bills,
                    &bill_dates,
                )?;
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
                    if amort_unapplied_int_credit > 0 {
                        for &bi in &open_indices {
                            if amort_unapplied_int_credit <= 0 {
                                break;
                            }
                            let b = &mut bills[bi];
                            let i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                            let credit = amort_unapplied_int_credit.min(i_rem);
                            if credit > 0 {
                                b.scheduled_interest_cents -= credit;
                                b.scheduled_principal_cents =
                                    checked_add_i64(b.scheduled_principal_cents, credit, "schedPrin")?;
                                amort_unapplied_int_credit -= credit;
                            }
                        }
                    }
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
                    // Issue #50: apply any unapplied interest credit (FORGIVE / negative interestAdjustment)
                    // directly to this bill's scheduled interest so freed cash reduces principal!
                    if amort_unapplied_int_credit > 0 {
                        let i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                        let credit = amort_unapplied_int_credit.min(i_rem);
                        if credit > 0 {
                            b.scheduled_interest_cents -= credit;
                            b.scheduled_principal_cents =
                                checked_add_i64(b.scheduled_principal_cents, credit, "schedPrin")?;
                            amort_unapplied_int_credit -= credit;
                        }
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

                // Issue #48 (FTC 16 CFR § 444.4): dated fee money only fills a gap that the fee itself
                // created on due bills (or the single next bill when payment was large enough); never carried forward!
                credit_dated_fee_gaps(
                    *eff,
                    net_cash,
                    dated_fees_paid_before_bills,
                    &bill_rem_before,
                    &sweep_indices,
                    &mut bills,
                    &bill_dates,
                )?;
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
                held_until_due_date: None,
            });
        }

        // Apply any remaining RE_AGE events up to snapshot (#51)
        apply_re_age_up_to(
            snapshot,
            &mut re_age_idx,
            &mut bills,
            &mut bill_dates,
            &mut deferred_carried_after,
            &mut period_anchor_days,
        )?;

        // Apply any remaining balance mods up to snapshot
        while am_mod_idx < bal_mods_as_of_snapshot.len() {
            let (_, amt) = bal_mods_as_of_snapshot[am_mod_idx];
            am_mod_idx += 1;
            running_loan_principal = checked_add_i64(running_loan_principal, amt, "runningLoanPrincipalCents")?.max(0);
            if let Some((_, np_prin, _)) = amort_post_near_payoff.as_mut() {
                *np_prin = checked_add_i64(*np_prin, amt, "amortNpPrin")?.max(0);
            }
            if amt > 0 && running_loan_principal > 0 {
                amort_paid_off = false;
                paid_off_date = None;
            }
        }

        // Apply any remaining forgiveness & interest adjustments on or before snapshot
        apply_amort_forgive_up_to(
            snapshot,
            false,
            &mut am_forgive_idx,
            &mut am_int_adj_idx,
            &mut running_loan_principal,
            total_paid_prin_running,
            &mut amort_opening_int_remaining,
            &mut amort_forgiven_prin,
            &mut amort_forgiven_int,
            &mut amort_unapplied_int_credit,
            &mut total_forgiven_cents,
            &mut amort_paid_off,
            &mut paid_off_date,
            &mut amort_post_near_payoff,
            &mut bills,
            &bill_dates,
            &deferred_carried_after,
            &mut dated_fees,
        )?;
        apply_amort_int_adjs_up_to(
            snapshot,
            &mut am_int_adj_idx,
            &mut amort_opening_int_remaining,
            &mut amort_unapplied_int_credit,
            &mut running_loan_principal,
            &mut amort_post_near_payoff,
        )?;
        apply_live_recalc_up_to(
            snapshot,
            false,
            &mut live_recalc_idx,
            &mut live_recalc_occurred,
            running_loan_principal,
            &mut bills,
            &bill_dates,
            &mut deferred_carried_after,
            &period_anchor_days,
        )?;
        amort_unapplied_int_credit_final = amort_unapplied_int_credit;
        amort_post_near_payoff_final = amort_post_near_payoff;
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

    let active_rate_m_at_snapshot = rate_timeline.effective_rate_at(snapshot);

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
        amort_ledger_principal_for_handoff,
    ) = if cancel_date_as_of.is_some() {
        unpaid_fees_now = 0;
        (0, 0, 0, 0, 0, 0)
    } else if matches!(
        input.billing_model,
        BillingModel::DailySimpleInterest | BillingModel::MonthlyOnBalance
    ) {
        let pd = calc_per_diem(dsi_principal)?;
        let eff_dsi_unpaid_int = dsi_unpaid_interest.max(0);
        let raw_payoff = checked_add_i64(
            checked_add_i64(dsi_principal, eff_dsi_unpaid_int, "payoffQuoteCents")?,
            unpaid_fees_now,
            "payoffQuoteCents",
        )?;
        // Issue #74: Subtract unused-day payoff credit on open MONTHLY_ON_BALANCE loans when enabled!
        let payoff_total = if input.billing_model == BillingModel::MonthlyOnBalance
            && dsi_principal > 0
            && unused_interest_credit_cents > 0
        {
            (raw_payoff - unused_interest_credit_cents).max(unpaid_fees_now)
        } else {
            raw_payoff
        };
        (dsi_principal, eff_dsi_unpaid_int, payoff_total, pd, 0i64, dsi_principal)
    } else if amort_paid_off {
        unpaid_fees_now = 0;
        (0, 0, 0, 0, 0, 0)
    } else if let Some((np_d, np_prin, np_int)) = amort_post_near_payoff_final {
        // Issue #49: Post-near-payoff residual balance accrues ONLY on the unpaid residual principal
        let stub = if snapshot > np_d && np_prin > 0 {
            accrue_across_rates_and_anchors(
                np_prin,
                np_d,
                snapshot,
                effective_base_rate_m,
                &rate_overrides_m,
                input.convention,
                input.rounding_mode,
                Some(effective_first_anchor),
                &anchor_schedule,
                ppy_u32,
                Some(&mut accrual_lines),
                Some("Amortized post-near-payoff accrual"),
            )?
            .0
        } else {
            0
        };
        let eff_int = checked_add_i64(np_int, stub, "amortNpInt")?.max(0);
        let pd = calc_per_diem(np_prin)?;
        let payoff_total = checked_add_i64(
            checked_add_i64(np_prin, eff_int, "payoffQuoteCents")?,
            unpaid_fees_now,
            "payoffQuoteCents",
        )?;
        (np_prin, eff_int, payoff_total, pd, 0i64, np_prin)
    } else {
        let q = compute_amortized_payoff_as_of(
            snapshot,
            schedule_start,
            opening_charged_through,
            initial_balance,
            amort_opening_int_remaining,
            &bal_mods_as_of_snapshot,
            total_paid_principal,
            amort_forgiven_prin,
            amort_unapplied_int_credit_final,
            &bills,
            &bill_dates,
            &deferred_carried_after,
            &dated_fees,
            effective_base_rate_m,
            &rate_overrides_m,
            input.convention,
            input.rounding_mode,
            effective_first_anchor,
            &anchor_schedule,
            ppy_u32,
            Some(&mut accrual_lines),
        )?;
        let pd = calc_per_diem(q.effective_rem_prin)?;
        let mut mod_as_of_s = 0i64;
        for &(md, amt) in &bal_mods_as_of_snapshot {
            if md <= snapshot {
                mod_as_of_s = checked_add_i64(mod_as_of_s, amt, "modCentsAsOf")?;
            }
        }
        let ledger_rem_prin = checked_sub_i64(
            checked_sub_i64(
                checked_add_i64(initial_balance, mod_as_of_s, "ledgerRemPrin")?,
                total_paid_principal,
                "ledgerRemPrin",
            )?,
            amort_forgiven_prin,
            "ledgerRemPrin",
        )?
        .max(0);
        (
            q.effective_rem_prin,
            q.total_unpaid_interest,
            q.payoff_total,
            pd,
            q.prepaid_overpayment,
            ledger_rem_prin,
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

    // Issue #67: Past due can NEVER exceed what the borrower owes to pay off the entire loan!
    if !is_paid_in_full {
        total_past_due_cents = total_past_due_cents.min(payoff_quote_cents);
    }

    // Build closing handoff snapshot in the exact `ServicingOpeningState` shape (#35, #52, #68, #69, #76)
    // Computed BEFORE any extra-principal future-bill trimming so `paymentsLeft` keeps all contractual periods (#68)!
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
                remaining_principal_cents: Some((b.scheduled_principal_cents - b.paid_principal_cents).max(0)),
                remaining_interest_cents: Some((b.scheduled_interest_cents - b.paid_interest_cents).max(0)),
            })
            .collect()
    };

    let mob_assessed_cutoff = mob_closing_last_assessed.unwrap_or(snapshot);
    let first_future_bill_idx: Option<usize> = if is_paid_in_full {
        None
    } else if input.billing_model == BillingModel::MonthlyOnBalance {
        // Issue #69 Case 1: NEVER advance `nextDueDate` past a bill whose monthly interest hasn't been assessed yet!
        bills
            .iter()
            .zip(bill_dates.iter())
            .position(|(_, &(_, d))| d > snapshot && d > mob_assessed_cutoff)
    } else {
        // Prefer the first unpaid future bill; if all future bills are $0 (e.g. termMonths: 24, #68), keep first d > snapshot!
        bills
            .iter()
            .zip(bill_dates.iter())
            .position(|(b, &(_, d))| d > snapshot && b.remaining_due_cents > 0)
            .or_else(|| {
                bills
                    .iter()
                    .zip(bill_dates.iter())
                    .position(|(_, &(_, d))| d > snapshot)
            })
    };

    // Issue #69 Case 4: When stopped after the last bill (`first_future_bill_idx.is_none()`),
    // emit `nextDueDate: ""` and `paymentsLeft: 0` instead of repeating a past due date!
    let closing_next_due = first_future_bill_idx
        .map(|idx| bills[idx].due_date.clone())
        .unwrap_or_default();
    let closing_payments_left = if is_paid_in_full {
        0u32
    } else if let Some(fi) = first_future_bill_idx {
        (bills.len().saturating_sub(fi)) as u32
    } else {
        0u32
    };
    let closing_paid_ahead = if is_paid_in_full {
        0
    } else if let Some(fi) = first_future_bill_idx {
        bills[fi..].iter().map(|b| b.total_paid_cents).sum()
    } else {
        0
    };

    // Issue #69 Case 5 & 6: Preserve active contract rate, permanent rate, temporary rate expiry, and suspension!
    let (snap_contract_rate_m, snap_temp_until, _, _) = rate_timeline.contract_rate_at(snapshot);
    let (_, snap_perm_rate_m, _) = rate_timeline.permanent_rate_at(snapshot);
    let closing_current_rate_pct = Some((snap_contract_rate_m as f64) / 10_000.0);
    let closing_perm_rate_pct = Some((snap_perm_rate_m as f64) / 10_000.0);
    let closing_temp_until = snap_temp_until.map(|d| d.to_iso());
    let closing_accrual_suspended = accrual_suspended_as_of_snapshot;

    // Issue #69 Case 7: Preserve ICMA due day and current period start / anchor day across handoffs!
    let (closing_due_day, closing_current_period_start, closing_current_period_anchor_day) =
        if let Some(fi) = first_future_bill_idx {
            let cur_anc = period_anchor_days.get(fi).copied().unwrap_or(effective_first_anchor);
            let next_anc = period_anchor_days.get(fi + 1).copied().unwrap_or(post_last_bill_anchor);
            (
                Some(next_anc),
                Some(bills[fi].period_start.clone()),
                Some(cur_anc),
            )
        } else {
            let last_start = active_due_dates
                .last()
                .map(|d| d.to_iso())
                .or_else(|| Some(schedule_start.to_iso()));
            (Some(post_last_bill_anchor), last_start, Some(post_last_bill_anchor))
        };

    // Issue #69 Case 3: Preserve AMORTIZED contractual scheduled balance for future bills!
    let closing_scheduled_principal_cents = if input.billing_model == BillingModel::Amortized && !is_paid_in_full {
        first_future_bill_idx.map(|fi| bills[fi].opening_balance_cents)
    } else {
        None
    };

    let (closing_principal, closing_unpaid_int, closing_accrued_stub, closing_charged_through) = if is_paid_in_full {
        (0, 0, 0, Some(snapshot.to_iso()))
    } else {
        match input.billing_model {
            BillingModel::DailySimpleInterest => (
                remaining_principal,
                dsi_closing_unpaid_interest,
                0,
                Some(snapshot.to_iso()),
            ),
            BillingModel::MonthlyOnBalance => (
                remaining_principal,
                mob_closing_billed_unpaid_interest,
                mob_closing_stub_interest,
                mob_closing_last_assessed.map(|d| d.to_iso()),
            ),
            BillingModel::Amortized => {
                if let Some((np_d, np_p, np_i)) = amort_post_near_payoff_final {
                    (np_p, np_i, (accrued_interest_to_snapshot_cents - np_i).max(0), Some(np_d.to_iso()))
                } else {
                    // Issue #69 Case 2: Do NOT include unpaid interest already inside `closing_unpaid_bills`
                    // (otherwise `opening` charges that interest twice!). Only carry unbilled opening/credit balance.
                    let mut billed_unpaid_int = amort_opening_int_remaining;
                    billed_unpaid_int = checked_sub_i64(
                        billed_unpaid_int,
                        amort_unapplied_int_credit_final,
                        "closingBilledInt",
                    )?;
                    // Issue #69 Case 3: `interestChargedThrough` for AMORTIZED is the `period_start` of the
                    // first future bill (or last bill due date if stopped past maturity), never advancing past
                    // a partially paid future bill so its scheduled interest builds identically on handoff!
                    let last_charged_due = if let Some(fi) = first_future_bill_idx {
                        Ymd::parse(&bills[fi].period_start)
                            .or_else(|| if fi > 0 { Some(bill_dates[fi - 1].1) } else { None })
                            .or(opening_charged_through)
                            .unwrap_or(schedule_start)
                    } else {
                        bill_dates
                            .last()
                            .map(|&(_, d)| d)
                            .or(opening_charged_through)
                            .unwrap_or(schedule_start)
                    };
                    let unpaid_bills_int_sum: i64 = closing_unpaid_bills
                        .iter()
                        .map(|ub| ub.remaining_interest_cents.unwrap_or(0))
                        .sum();
                    let stub_only = (accrued_interest_to_snapshot_cents
                        - billed_unpaid_int.max(0)
                        - unpaid_bills_int_sum)
                        .max(0);
                    (
                        amort_ledger_principal_for_handoff,
                        billed_unpaid_int,
                        stub_only,
                        Some(last_charged_due.to_iso()),
                    )
                }
            }
        }
    };

    let closing_snapshot = ServicingOpeningState {
        as_of: snapshot.to_iso(),
        principal_cents: closing_principal,
        unpaid_interest_cents: closing_unpaid_int,
        accrued_since_due_date_cents: closing_accrued_stub,
        interest_charged_through: closing_charged_through,
        paid_ahead_cents: closing_paid_ahead,
        unpaid_fees_cents: unpaid_fees_now,
        unpaid_bills: closing_unpaid_bills,
        next_due_date: closing_next_due,
        payments_left: closing_payments_left,
        current_annual_rate_pct: closing_current_rate_pct,
        permanent_annual_rate_pct: closing_perm_rate_pct,
        temporary_rate_until: closing_temp_until,
        accrual_suspended: closing_accrual_suspended,
        due_day: closing_due_day,
        current_period_start: closing_current_period_start,
        current_period_anchor_day: closing_current_period_anchor_day,
        scheduled_principal_cents: closing_scheduled_principal_cents,
        accrual_carry_exact_num: dsi_closing_carry.map(|c| c.rem_num.to_string()),
        accrual_carry_exact_den: dsi_closing_carry.map(|c| c.rem_den.to_string()),
        accrual_carry_booked_cents: dsi_closing_carry.map(|c| c.booked_cents).unwrap_or(0),
    };

    // Projected payoff date & final payment given current principal and remaining scheduled payments (#60, #75.2)
    let unpaid_future_bills: Vec<(&ServicingBill, Ymd)> = bills
        .iter()
        .zip(bill_dates.iter())
        .filter(|(b, &(_, d))| d > snapshot && b.remaining_due_cents > 0)
        .map(|(b, &(_, d))| (b, d))
        .collect();
    let mut proj_final_period_int: i64 = 0;
    let (projected_payoff_date, projected_final_payment_cents, projected_remaining_payments) = if is_paid_in_full {
        (paid_off_date.map(|d| d.to_iso()), Some(0), 0u32)
    } else if remaining_principal <= 0 {
        let next_d = unpaid_future_bills
            .first()
            .map(|(b, _)| b.due_date.clone())
            .unwrap_or_else(|| snapshot.to_iso());
        (Some(next_d), Some(payoff_quote_cents), if payoff_quote_cents > 0 { 1 } else { 0 })
    } else {
        let mut proj_prin = remaining_principal;
        let mut proj_fees = unpaid_fees_now;
        let mut proj_cursor = if input.billing_model == BillingModel::MonthlyOnBalance {
            mob_closing_last_assessed.unwrap_or(snapshot)
        } else {
            snapshot
        };
        let mut proj_int = if input.billing_model == BillingModel::MonthlyOnBalance {
            mob_closing_billed_unpaid_interest.max(0)
        } else if input.billing_model == BillingModel::Amortized && amort_post_near_payoff_final.is_none() {
            // Issue #75.2: For AMORTIZED, start from billed unpaid interest (due <= snapshot), NOT mid-month stub,
            // because each future bill adds its scheduled interest directly!
            let mut due_unpaid_i = amort_opening_int_remaining;
            for (b, &(_, d)) in bills.iter().zip(bill_dates.iter()) {
                if d <= snapshot {
                    due_unpaid_i = checked_add_i64(
                        due_unpaid_i,
                        (b.scheduled_interest_cents - b.paid_interest_cents).max(0),
                        "projAmortUnpaidInt",
                    )?;
                }
            }
            (due_unpaid_i - amort_unapplied_int_credit_final).max(0)
        } else {
            accrued_interest_to_snapshot_cents
        };
        let mut proj_count = 0u32;
        let mut proj_date: Option<String> = None;
        let mut proj_final: Option<i64> = None;
        // Include future scheduled bills (`d > snapshot && b.total_due_cents > 0`), skipping a future bill
        // that was ALREADY satisfied early by a payment strictly inside its own billing period (`period_start < p_eff < d`)
        // so early-window payments aren't simulated twice, while extra cash paid on an earlier due date still projects
        // regular monthly payments starting on the next due date!
        let future_sched: Vec<(Ymd, i64, u8, i64)> = bills
            .iter()
            .zip(bill_dates.iter())
            .enumerate()
            .filter(|(_, (b, &(_, d)))| {
                if d <= snapshot || b.total_due_cents <= 0 {
                    return false;
                }
                if b.remaining_due_cents == 0 {
                    if let Some(ps) = Ymd::parse(&b.period_start) {
                        let paid_inside_own_period = b.payments.iter().any(|p| {
                            Ymd::parse(&p.effective_date).is_some_and(|pe| pe > ps && pe < d)
                        });
                        if paid_inside_own_period {
                            return false;
                        }
                    }
                }
                true
            })
            .map(|(idx, (b, &(_, d)))| {
                let pmt = b.total_due_cents;
                let anc = period_anchor_days.get(idx).copied().unwrap_or(effective_first_anchor);
                let sched_rem_i = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                (d, pmt, anc, sched_rem_i)
            })
            .collect();
        let last_sched_idx = future_sched.len().saturating_sub(1);
        for (i, &(due_d, pmt_c, anc, sched_rem_i)) in future_sched.iter().enumerate() {
            if proj_prin <= 0 && proj_int <= 0 && proj_fees <= 0 {
                break;
            }
            let period_int = if input.billing_model == BillingModel::Amortized && amort_post_near_payoff_final.is_none() {
                // Issue #75.2: AMORTIZED loans charge each bill's scheduled interest, not interest on real balance!
                sched_rem_i
            } else if input.billing_model == BillingModel::MonthlyOnBalance {
                let rate_m = rate_overrides_m
                    .iter()
                    .rev()
                    .find(|(d, _)| *d <= proj_cursor)
                    .map(|(_, r)| *r)
                    .unwrap_or(effective_base_rate_m);
                let num = (proj_prin as i128).saturating_mul(rate_m as i128);
                let den = (ppy_u32 as i128) * 1_000_000i128;
                i128_to_i64_checked(round_rational(num, den, input.rounding_mode), "projMobInt")?
            } else if due_d > proj_cursor {
                accrue_across_rates_and_anchors(
                    proj_prin,
                    proj_cursor,
                    due_d,
                    effective_base_rate_m,
                    &rate_overrides_m,
                    input.convention,
                    input.rounding_mode,
                    Some(anc),
                    &anchor_schedule,
                    ppy_u32,
                    None,
                    None,
                )?
                .0
            } else {
                0
            };
            proj_int = checked_add_i64(proj_int, period_int, "projInt")?;
            let total_needed = checked_add_i64(
                checked_add_i64(proj_prin, proj_int, "projNeed")?,
                proj_fees,
                "projNeed",
            )?;
            proj_count += 1;
            proj_date = Some(due_d.to_iso());
            if i == last_sched_idx || pmt_c >= total_needed {
                proj_final = Some(total_needed);
                proj_final_period_int = proj_int;
                break;
            } else {
                let mut rem = pmt_c;
                let pf = rem.min(proj_fees);
                proj_fees -= pf;
                rem -= pf;
                let pi = rem.min(proj_int);
                proj_int -= pi;
                rem -= pi;
                let pp = rem.min(proj_prin);
                proj_prin -= pp;
                proj_final = Some(pmt_c);
                proj_cursor = due_d;
            }
        }
        (proj_date, proj_final, proj_count)
    };

    // Issue #67: When extra principal / curtailment / forgiveness genuinely shortened the loan ahead of schedule,
    // cap the projected final bill (or an open bill due today) to what the loan needs, and zero trailing unpaid bills!
    let had_extra_principal_or_forgive = total_forgiven_cents > 0
        || deposit_traces.iter().any(|t| {
            t.applied_as_of_snapshot
                && (t.excess_to_principal_cents > 0 || t.net_applied_cents > initial_pmt)
        });
    if !is_paid_in_full && remaining_principal > 0 && had_extra_principal_or_forgive {
        let sched_bal_at_snapshot = bills
            .iter()
            .zip(bill_dates.iter())
            .rev()
            .find(|(b, &(_, d))| d <= snapshot || (b.remaining_due_cents == 0 && b.total_paid_cents > 0))
            .map(|(b, _)| b.closing_balance_cents)
            .unwrap_or(initial_balance);
        let ahead_of_schedule = remaining_principal < sched_bal_at_snapshot;
        let proj_po_ymd = projected_payoff_date.as_deref().and_then(Ymd::parse);
        // 1. If an open unpaid bill on `due == snapshot` exceeds today's payoff, cap it and clear trailing unpaid bills
        let mut capped_on_snapshot = false;
        if total_past_due_cents == 0 && ahead_of_schedule {
            for (b, &(_, d)) in bills.iter_mut().zip(bill_dates.iter()) {
                if d == snapshot && b.total_paid_cents == 0 && b.remaining_due_cents > payoff_quote_cents {
                    let old_si = b.scheduled_interest_cents;
                    let cap = payoff_quote_cents;
                    let new_si = accrued_interest_to_snapshot_cents.min(cap);
                    let new_sp = (cap - new_si).max(0);
                    b.scheduled_interest_cents = new_si;
                    b.scheduled_principal_cents = new_sp;
                    b.total_due_cents = cap;
                    b.remaining_due_cents = cap;
                    b.closing_balance_cents = 0;
                    total_scheduled_interest_cents = (total_scheduled_interest_cents - old_si + new_si).max(0);
                    capped_on_snapshot = true;
                } else if capped_on_snapshot && d > snapshot && b.total_paid_cents == 0 && b.total_due_cents > 0 {
                    total_scheduled_interest_cents =
                        (total_scheduled_interest_cents - b.scheduled_interest_cents).max(0);
                    b.opening_balance_cents = 0;
                    b.scheduled_interest_cents = 0;
                    b.scheduled_principal_cents = 0;
                    b.total_due_cents = 0;
                    b.remaining_due_cents = 0;
                    b.closing_balance_cents = 0;
                    b.status = "PAID".into();
                }
            }
        }
        // 2. If extra principal shortened the projected payoff to an earlier bill (`po_d < last_bill_due`),
        //    cap the bill on `proj_po_ymd` to `projected_final_payment_cents` and zero unpaid bills strictly after `proj_po_ymd`!
        if !capped_on_snapshot && ahead_of_schedule {
            if let (Some(po_d), Some(pf_c)) = (proj_po_ymd, projected_final_payment_cents) {
                let last_nonzero_due = bills
                    .iter()
                    .zip(bill_dates.iter())
                    .rev()
                    .find(|(b, _)| b.total_due_cents > 0)
                    .map(|(_, &(_, d))| d);
                let shortened = last_nonzero_due.is_some_and(|ld| po_d < ld);
                if shortened {
                    for (b, &(_, d)) in bills.iter_mut().zip(bill_dates.iter()) {
                        if d == po_d && d > snapshot && b.total_paid_cents == 0 && pf_c < b.total_due_cents {
                            let old_si = b.scheduled_interest_cents;
                            let new_si = proj_final_period_int.min(pf_c);
                            let new_sp = (pf_c - new_si).max(0);
                            b.scheduled_interest_cents = new_si;
                            b.scheduled_principal_cents = new_sp;
                            b.total_due_cents = pf_c;
                            b.remaining_due_cents = pf_c;
                            b.closing_balance_cents = 0;
                            total_scheduled_interest_cents =
                                (total_scheduled_interest_cents - old_si + new_si).max(0);
                        } else if d > po_d && b.total_paid_cents == 0 && b.total_due_cents > 0 {
                            total_scheduled_interest_cents =
                                (total_scheduled_interest_cents - b.scheduled_interest_cents).max(0);
                            b.opening_balance_cents = 0;
                            b.scheduled_interest_cents = 0;
                            b.scheduled_principal_cents = 0;
                            b.total_due_cents = 0;
                            b.remaining_due_cents = 0;
                            b.closing_balance_cents = 0;
                            b.status = "PAID".into();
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
        projected_payoff_date,
        projected_final_payment_cents,
        projected_remaining_payments,
        unused_interest_credit_cents,
        held_early_payments_cents,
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

/// One side of a `compareInterestMethods` comparison (#58).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompareInterestMethodRule {
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub billing_model: Option<BillingModel>,
    #[serde(default)]
    pub convention: Option<DayCountConvention>,
    #[serde(default)]
    pub rounding_mode: Option<RoundingMode>,
    #[serde(default)]
    pub early_payment_window_days: Option<u32>,
    #[serde(default)]
    pub partial_months: Option<PartialMonthRule>,
    #[serde(default)]
    pub credit_unused_days_on_payoff: Option<bool>,
    #[serde(default)]
    pub early_installments: Option<EarlyInstallmentRule>,
    #[serde(default)]
    pub interest_rounding_rule: Option<DsiInterestRoundingRule>,
}

/// Input for `compare_interest_methods` (#58).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompareInterestMethodsInput {
    pub loan: ServicingLoanInput,
    #[serde(default)]
    pub deposits: Vec<ServicingDeposit>,
    pub a: CompareInterestMethodRule,
    pub b: CompareInterestMethodRule,
    #[serde(default)]
    pub close_on: Option<String>,
}

/// Per-payment side-by-side comparison row emitted by `compare_interest_methods` (#58).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComparedPaymentRow {
    pub deposit_id: String,
    pub effective_date: String,
    pub is_closing_payoff: bool,
    pub a_interest_cents: i64,
    pub b_interest_cents: i64,
    pub interest_diff_cents: i64,
    pub a_principal_cents: i64,
    pub b_principal_cents: i64,
    pub principal_diff_cents: i64,
    pub a_balance_after_cents: i64,
    pub b_balance_after_cents: i64,
    pub balance_diff_cents: i64,
    pub cause: Option<String>,
}

/// Payoff comparison when `closeOn` is supplied (#58).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComparedPayoffSummary {
    pub close_on: String,
    pub a_payoff_cents: i64,
    pub b_payoff_cents: i64,
    pub payoff_diff_cents: i64,
    pub a_payoff_interest_cents: i64,
    pub b_payoff_interest_cents: i64,
    pub payoff_interest_diff_cents: i64,
}

/// Full side-by-side report returned by `compare_interest_methods` (#58).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompareInterestMethodsReport {
    pub core_version: String,
    pub loan_id: String,
    pub a_label: String,
    pub b_label: String,
    pub snapshot_date: String,
    pub payments: Vec<ComparedPaymentRow>,
    pub a_total_interest_cents: i64,
    pub b_total_interest_cents: i64,
    pub total_interest_diff_cents: i64,
    pub a_ending_principal_cents: i64,
    pub b_ending_principal_cents: i64,
    pub ending_principal_diff_cents: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payoff: Option<ComparedPayoffSummary>,
}

fn apply_compare_rule(base: &ServicingLoanInput, rule: &CompareInterestMethodRule) -> ServicingLoanInput {
    let mut out = base.clone();
    if let Some(bm) = rule.billing_model {
        out.billing_model = bm;
    }
    if let Some(conv) = rule.convention {
        out.convention = conv;
    }
    if let Some(rm) = rule.rounding_mode {
        out.rounding_mode = rm;
    }
    if let Some(epw) = rule.early_payment_window_days {
        out.early_payment_window_days = Some(epw);
    }
    if let Some(pm) = rule.partial_months {
        out.partial_months = pm;
    }
    if let Some(cu) = rule.credit_unused_days_on_payoff {
        out.credit_unused_days_on_payoff = cu;
    }
    if let Some(ei) = rule.early_installments {
        out.early_installments = ei;
    }
    if let Some(irr) = rule.interest_rounding_rule {
        out.interest_rounding_rule = irr;
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn classify_compare_cause(
    eff: Ymd,
    is_closing_payoff: bool,
    interest_diff: i64,
    prev_balance_diff: i64,
    oldest_bill_due: Option<Ymd>,
    due_dates: &[Ymd],
    dep_amount: i64,
    regular_pmt: i64,
    a_conv: DayCountConvention,
    b_conv: DayCountConvention,
    a_bm: BillingModel,
    b_bm: BillingModel,
) -> Option<String> {
    if interest_diff == 0 {
        return None;
    }
    if is_closing_payoff {
        return Some("Payoff stub accrual / balance carry-over difference".into());
    }
    // Issue #75.1: Compare against the oldest bill paid by this deposit (never a later upcoming bill just because it's closer!)
    let target_due = oldest_bill_due
        .or_else(|| due_dates.iter().min_by_key(|&&d| (d.days_between(eff)).abs()).copied());
    if let Some(due_d) = target_due {
        let delta_days = due_d.days_between(eff);
        if delta_days > 0 {
            return Some(format!("Late payment ({}d after due date {})", delta_days, due_d));
        }
        if delta_days < 0 {
            return Some(format!("Early payment ({}d before due date {})", -delta_days, due_d));
        }
    }
    if regular_pmt > 0 && dep_amount > regular_pmt {
        return Some("Extra principal payment".into());
    }
    if prev_balance_diff != 0 && a_bm != b_bm {
        return Some("Prior balance divergence & billing-model accrual difference".into());
    }
    if a_conv != b_conv {
        return Some(format!("Day-count convention difference ({:?} vs {:?})", a_conv, b_conv));
    }
    if a_bm != b_bm {
        return Some(format!("Billing model difference ({:?} vs {:?})", a_bm, b_bm));
    }
    Some("Rounding or odd-period difference".into())
}

/// Compare two interest-calculation rule sets (`a` vs `b`) on the same loan and payment history (#58).
pub fn compare_interest_methods(
    input: &CompareInterestMethodsInput,
) -> Result<CompareInterestMethodsReport, String> {
    let mut base = input.loan.clone();
    if !input.deposits.is_empty() {
        base.deposits = input.deposits.clone();
    }
    let snapshot_date = if let Some(ref c) = input.close_on {
        Ymd::parse(c).ok_or_else(|| format!("Invalid closeOn date: {}", c))?;
        c.clone()
    } else if !base.snapshot_date.trim().is_empty() {
        base.snapshot_date.clone()
    } else {
        base.deposits
            .iter()
            .map(|d| d.effective_date.as_str())
            .max()
            .unwrap_or(base.start_date.as_str())
            .to_string()
    };
    base.snapshot_date = snapshot_date.clone();

    let mut loan_a = apply_compare_rule(&base, &input.a);
    let mut loan_b = apply_compare_rule(&base, &input.b);

    let a_label = input
        .a
        .label
        .clone()
        .unwrap_or_else(|| format!("{:?}/{:?}", loan_a.billing_model, loan_a.convention));
    let b_label = input
        .b
        .label
        .clone()
        .unwrap_or_else(|| format!("{:?}/{:?}", loan_b.billing_model, loan_b.convention));

    let rep_a_pre = evaluate_servicing_loan(&loan_a)?;
    let rep_b_pre = evaluate_servicing_loan(&loan_b)?;

    let (rep_a, rep_b, payoff_summary) = if let Some(ref close_on) = input.close_on {
        let quote_a = rep_a_pre.summary.payoff_quote_cents;
        let quote_b = rep_b_pre.summary.payoff_quote_cents;
        if quote_a > 0 {
            loan_a.deposits.push(ServicingDeposit {
                id: "PAYOFF".into(),
                effective_date: close_on.clone(),
                amount_cents: quote_a,
                ..Default::default()
            });
        }
        if quote_b > 0 {
            loan_b.deposits.push(ServicingDeposit {
                id: "PAYOFF".into(),
                effective_date: close_on.clone(),
                amount_cents: quote_b,
                ..Default::default()
            });
        }
        let closed_a = evaluate_servicing_loan(&loan_a)?;
        let closed_b = evaluate_servicing_loan(&loan_b)?;
        let a_po_int = closed_a
            .deposit_traces
            .iter()
            .find(|t| t.deposit_id == "PAYOFF")
            .map(|t| t.allocated_interest_cents)
            .unwrap_or(0);
        let b_po_int = closed_b
            .deposit_traces
            .iter()
            .find(|t| t.deposit_id == "PAYOFF")
            .map(|t| t.allocated_interest_cents)
            .unwrap_or(0);
        let ps = ComparedPayoffSummary {
            close_on: close_on.clone(),
            a_payoff_cents: quote_a,
            b_payoff_cents: quote_b,
            payoff_diff_cents: quote_a - quote_b,
            a_payoff_interest_cents: a_po_int,
            b_payoff_interest_cents: b_po_int,
            payoff_interest_diff_cents: a_po_int - b_po_int,
        };
        (closed_a, closed_b, Some(ps))
    } else {
        (rep_a_pre, rep_b_pre, None)
    };

    let due_dates: Vec<Ymd> = rep_a
        .bills
        .iter()
        .filter_map(|b| Ymd::parse(&b.due_date))
        .collect();
    let reg_pmt = rep_a.summary.regular_payment_cents;

    let mut payments = Vec::with_capacity(rep_a.deposit_traces.len().max(rep_b.deposit_traces.len()));
    let mut prev_bal_diff = 0i64;
    for (ta, tb) in rep_a.deposit_traces.iter().zip(rep_b.deposit_traces.iter()) {
        let is_po = input.close_on.is_some() && ta.deposit_id == "PAYOFF";
        let int_diff = ta.allocated_interest_cents - tb.allocated_interest_cents;
        let prin_diff = ta.allocated_principal_cents - tb.allocated_principal_cents;
        let bal_diff = ta.loan_principal_after_cents - tb.loan_principal_after_cents;
        let eff = Ymd::parse(&ta.effective_date).unwrap_or(Ymd { year: 2000, month: 1, day: 1 });
        let oldest_bill_due = ta
            .bill_allocations
            .iter()
            .filter_map(|a| Ymd::parse(&a.due_date))
            .min()
            .or_else(|| tb.bill_allocations.iter().filter_map(|a| Ymd::parse(&a.due_date)).min());
        let cause = classify_compare_cause(
            eff,
            is_po,
            int_diff,
            prev_bal_diff,
            oldest_bill_due,
            &due_dates,
            ta.gross_amount_cents,
            reg_pmt,
            loan_a.convention,
            loan_b.convention,
            loan_a.billing_model,
            loan_b.billing_model,
        );
        payments.push(ComparedPaymentRow {
            deposit_id: ta.deposit_id.clone(),
            effective_date: ta.effective_date.clone(),
            is_closing_payoff: is_po,
            a_interest_cents: ta.allocated_interest_cents,
            b_interest_cents: tb.allocated_interest_cents,
            interest_diff_cents: int_diff,
            a_principal_cents: ta.allocated_principal_cents,
            b_principal_cents: tb.allocated_principal_cents,
            principal_diff_cents: prin_diff,
            a_balance_after_cents: ta.loan_principal_after_cents,
            b_balance_after_cents: tb.loan_principal_after_cents,
            balance_diff_cents: bal_diff,
            cause,
        });
        prev_bal_diff = bal_diff;
    }

    let a_total_int = rep_a.summary.total_paid_interest_cents;
    let b_total_int = rep_b.summary.total_paid_interest_cents;
    let a_end_prin = rep_a.summary.remaining_principal_cents;
    let b_end_prin = rep_b.summary.remaining_principal_cents;

    Ok(CompareInterestMethodsReport {
        core_version: env!("CARGO_PKG_VERSION").to_string(),
        loan_id: base.id,
        a_label,
        b_label,
        snapshot_date,
        payments,
        a_total_interest_cents: a_total_int,
        b_total_interest_cents: b_total_int,
        total_interest_diff_cents: a_total_int - b_total_int,
        a_ending_principal_cents: a_end_prin,
        b_ending_principal_cents: b_end_prin,
        ending_principal_diff_cents: a_end_prin - b_end_prin,
        payoff: payoff_summary,
    })
}

/// Flexible JSON entry point for `compare_interest_methods` allowing `loan` to omit fields supplied by `a`/`b`/`closeOn`/`deposits` (#58).
pub fn compare_interest_methods_from_json(json: &str) -> Result<CompareInterestMethodsReport, String> {
    let mut root: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("Invalid compareInterestMethods JSON: {}", e))?;
    let obj = root
        .as_object_mut()
        .ok_or_else(|| "compareInterestMethods input must be a JSON object".to_string())?;
    let close_on = obj.get("closeOn").and_then(|v| v.as_str()).map(|s| s.to_string());
    let deposits_val = obj.get("deposits").cloned();
    let a_val = obj.get("a").cloned().unwrap_or(serde_json::Value::Null);
    if let Some(loan_obj) = obj.get_mut("loan").and_then(|v| v.as_object_mut()) {
        if !loan_obj.contains_key("id") {
            loan_obj.insert("id".into(), serde_json::Value::String("compare".into()));
        }
        if !loan_obj.contains_key("name") {
            loan_obj.insert("name".into(), serde_json::Value::String("Compare Interest Methods".into()));
        }
        if !loan_obj.contains_key("billingModel") {
            let bm = a_val
                .get("billingModel")
                .cloned()
                .unwrap_or_else(|| serde_json::Value::String("DAILY_SIMPLE_INTEREST".into()));
            loan_obj.insert("billingModel".into(), bm);
        }
        if !loan_obj.contains_key("convention") {
            let conv = a_val
                .get("convention")
                .cloned()
                .unwrap_or_else(|| serde_json::Value::String("THIRTY_360".into()));
            loan_obj.insert("convention".into(), conv);
        }
        if !loan_obj.contains_key("allocationStrategy") {
            loan_obj.insert("allocationStrategy".into(), serde_json::Value::String("FIFO".into()));
        }
        if !loan_obj.contains_key("roundingMode") {
            let rm = a_val
                .get("roundingMode")
                .cloned()
                .unwrap_or_else(|| serde_json::Value::String("ROUND_HALF_UP".into()));
            loan_obj.insert("roundingMode".into(), rm);
        }
        if !loan_obj.contains_key("snapshotDate") {
            let fallback = close_on
                .clone()
                .or_else(|| {
                    deposits_val
                        .as_ref()
                        .and_then(|v| v.as_array())
                        .and_then(|arr| {
                            arr.iter()
                                .filter_map(|d| d.get("effectiveDate").and_then(|s| s.as_str()))
                                .max()
                                .map(|s| s.to_string())
                        })
                })
                .or_else(|| loan_obj.get("startDate").and_then(|v| v.as_str()).map(|s| s.to_string()))
                .unwrap_or_else(|| "2026-01-01".into());
            loan_obj.insert("snapshotDate".into(), serde_json::Value::String(fallback));
        }
    }
    let parsed: CompareInterestMethodsInput =
        serde_json::from_value(root).map_err(|e| format!("Invalid compareInterestMethods input: {}", e))?;
    compare_interest_methods(&parsed)
}
