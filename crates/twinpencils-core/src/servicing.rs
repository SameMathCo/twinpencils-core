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
use crate::rounding::{round_rational, RoundingMode};
use crate::tila::{
    generate_tila_disclosure_dated_multi_advance, TilaDisclosure, TilaPaymentRow,
};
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

    /// 40-year payment limit per frequency (#86).
    pub fn max_payments(self) -> u32 {
        match self {
            PaymentFrequency::Monthly => 480,
            PaymentFrequency::SemiMonthly => 960,
            PaymentFrequency::BiWeekly => 1_040,
            PaymentFrequency::Weekly => 2_080,
        }
    }

    /// Frequency-aware default early-payment window in days for `MONTHLY_ON_BALANCE` (~half a period, #87).
    pub fn default_early_payment_window_days(self) -> u32 {
        match self {
            PaymentFrequency::Monthly => 15,
            PaymentFrequency::SemiMonthly => 7,
            PaymentFrequency::BiWeekly => 7,
            PaymentFrequency::Weekly => 3,
        }
    }

    /// Default semi-monthly day pair derived from a start date's day of month (#85, #91).
    pub fn default_semi_monthly_pair(anchor_day: u8) -> [u8; 2] {
        if anchor_day <= 15 {
            [anchor_day, anchor_day + 15]
        } else {
            [anchor_day - 15, anchor_day]
        }
    }

    /// Whether `start..due` is one whole period. The due day counts only when the period starts on it
    /// (Feb 28 -> Mar 31 with due day 31), so Jan 1 -> Feb 15 and Jan 15 -> Feb 1 aren't whole months (#143).
    pub fn is_whole_period(self, start: Ymd, due: Ymd, due_day: u8, pair: [u8; 2]) -> bool {
        let last = days_in_month(start.year, start.month);
        match self {
            PaymentFrequency::Monthly => {
                start.add_months(1, Some(start.day)) == due
                    || (start.day == due_day.min(last) && start.add_months(1, Some(due_day)) == due)
            }
            PaymentFrequency::SemiMonthly => {
                pair.iter().any(|&d| start.day == d.min(last))
                    && Self::next_semi_monthly_on_pair(start, pair, false) == due
            }
            _ => self.due_date_for_period(start, 1) == due,
        }
    }

    /// Next semi-monthly due date strictly after `after` (or `>= after` when `inclusive == true`)
    /// using the fixed pair `[d1, d2]` (where `d1 < d2`, clamped only per month length, #85, #91).
    pub fn next_semi_monthly_on_pair(after: Ymd, pair: [u8; 2], inclusive: bool) -> Ymd {
        let [d1, d2] = if pair[0] <= pair[1] {
            pair
        } else {
            [pair[1], pair[0]]
        };
        let mut y = after.year;
        let mut m = after.month;
        loop {
            let dim = days_in_month(y, m);
            let c1 = Ymd::new(y, m, d1.min(dim)).unwrap();
            if if inclusive { c1 >= after } else { c1 > after } {
                return c1;
            }
            let c2 = Ymd::new(y, m, d2.min(dim)).unwrap();
            if if inclusive { c2 >= after } else { c2 > after } {
                return c2;
            }
            if m == 12 {
                y += 1;
                m = 1;
            } else {
                m += 1;
            }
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

/// How a deposit refund affects loan balances and interest accrual (#147).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RefundMode {
    /// Forward-dated cash refund (default): leaves the original payment intact prior to
    /// `refund.effectiveDate`, then deducts unallocated overpayment first and reverses remaining
    /// cash from principal -> interest -> fees starting on `refund.effectiveDate` (no retroactive interest).
    #[default]
    CashRefund,
    /// Back-dated reversal: subtracts the refund from the original deposit before replay,
    /// as if the payment had been smaller from its original `effectiveDate`.
    BackdatedReversal,
}

/// Unearned origination fee rebate method applied on early payoff (#145 Missing #4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OriginationFeeRebateMethod {
    #[default]
    None,
    /// Straight-line pro-rata rebate based on remaining calendar days until contractual maturity.
    ProRataTime,
    /// Sum-of-the-digits (Rule of 78) rebate based on remaining scheduled payment periods.
    RuleOf78,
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
    /// Bypass contract `rateFloorBps` (e.g., statutory SCRA or hardship cut, #145 Missing #2).
    #[serde(default)]
    pub ignore_floor: bool,
    /// Bypass contract `rateCapBps` (#145 Missing #2).
    #[serde(default)]
    pub ignore_cap: bool,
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
    /// True when this positive advance was planned and disclosed at origination (included in TILA
    /// Regulation Z Appendix J multi-advance APR and `amountFinancedCents`, #145 Missing #6).
    #[serde(default)]
    pub planned_at_origination: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingFeeItem {
    pub period: u32,
    pub fee_cents: i64,
    #[serde(default)]
    pub label: String,
    /// Explicit Regulation Z finance-charge classification for TILA disclosures (#139, #145).
    /// When omitted, non-late per-term fees are treated as finance charges and a warning is emitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finance_charge: Option<bool>,
    /// Optional fee classification (`LATE`, `RETURNED_PAYMENT`, `OTHER`) avoiding label-substring heuristics (#145).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<DatedFeeKind>,
}

fn is_late_per_term_fee(f: &ServicingFeeItem) -> bool {
    f.kind == Some(DatedFeeKind::Late)
        || (f.kind.is_none() && f.label.to_ascii_lowercase().contains("late"))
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

/// Dated fee owed from `effectiveDate` until paid or `waivedDate` (#33, #84).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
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
    /// Date on which the fee waiver was entered into the system (for `asKnownOnDate` queries; defaults to `waivedDate`, #84).
    #[serde(default)]
    pub waive_entered_date: Option<String>,
    #[serde(default)]
    pub label: String,
    /// Optional bill due date (`YYYY-MM-DD`) this fee belongs to, overriding date-window matching in `lateFeeRule` (#124).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bill_due_date: Option<String>,
}

/// Amount to capitalize in `ADD_TO_PRINCIPAL`: either `"ALL"` or an integer amount in cents (#96).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddToPrincipalAmount {
    All,
    Cents(i64),
}

impl Serialize for AddToPrincipalAmount {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match *self {
            AddToPrincipalAmount::All => serializer.serialize_str("ALL"),
            AddToPrincipalAmount::Cents(c) => serializer.serialize_i64(c),
        }
    }
}

impl<'de> Deserialize<'de> for AddToPrincipalAmount {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = AddToPrincipalAmount;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("\"ALL\" or an integer cent amount")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                if v == "ALL" {
                    Ok(AddToPrincipalAmount::All)
                } else {
                    Err(E::custom(format!("expected \"ALL\" or integer cents, got \"{}\"", v)))
                }
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(AddToPrincipalAmount::Cents(v))
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
                i64::try_from(v)
                    .map(AddToPrincipalAmount::Cents)
                    .map_err(|_| E::custom("amount out of i64 range"))
            }
        }
        deserializer.deserialize_any(V)
    }
}

/// When a `SET_ASIDE` (deferred non-interest-bearing principal) balance becomes due (#96).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SetAsideDueOn {
    #[default]
    LastBill,
}

/// How unpaid accrued interest is handled inside a `MODIFY` change (#99).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ModifyUnpaidInterestRule {
    #[default]
    Keep,
    AddToPrincipal,
    Forgive,
}

/// How past-due bills are handled inside a `MODIFY` change (#99).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ModifyPastDueBillsRule {
    #[default]
    Keep,
    Clear,
}

/// Sections that may be requested via `include` on `evaluateServicingLoan` / `evaluateServicingPortfolio` (#90).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ServicingReportSection {
    Summary,
    Highlights,
    Tila,
    Bills,
    DepositTraces,
    FeeLedger,
    InterestAdjustments,
    AccrualLines,
    ClosingSnapshot,
    Markdown,
    LateFees,
    Modifications,
    Warnings,
    AmountsAsked,
}

/// Non-fatal input warning emitted on `ServicingEvaluationReport.warnings` (#102).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServicingWarning {
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    pub message: String,
}

/// Late-fee calculation mode for contract-driven late-fee rules (#92).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LateFeeCalcMode {
    FlatCents,
    PercentOfInstallment,
    #[default]
    PercentOfUnpaid,
}

/// Calculation formula for `ServicingLateFeeRule` (#92).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingLateFeeCalculation {
    #[serde(default)]
    pub mode: LateFeeCalcMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flat_cents: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_bps: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_cents: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_cents: Option<i64>,
}

/// Contract late-fee rule evaluated against actual bill balances after grace days (#92).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingLateFeeRule {
    pub grace_days: u32,
    #[serde(default)]
    pub extend_grace_to_business_day: bool,
    /// Holiday calendar used when `extendGraceToBusinessDay` is true (defaults to `FEDERAL_RESERVE`, #145 Missing #3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holiday_calendar: Option<crate::timing::HolidayCalendar>,
    /// Optional custom holiday dates (`YYYY-MM-DD`) treated as non-business days for `extendGraceToBusinessDay` (#145 Missing #3).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_holidays: Vec<String>,
    pub calculation: ServicingLateFeeCalculation,
    #[serde(default = "default_one_u32")]
    pub max_occurrences_per_period: u32,
    #[serde(default = "default_true")]
    pub anti_pyramiding: bool,
    /// When true, automatically assesses calculated late fees onto the loan ledger.
    #[serde(default)]
    pub apply_to_loan: bool,
    #[serde(default)]
    pub assess_on_skipped: bool,
    #[serde(default)]
    pub assess_while_suspended: bool,
}

fn default_one_u32() -> u32 {
    1
}

/// Per-bill late-fee determination and optional audit comparison against charged `fees` (#92).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServicingLateFeeCheck {
    pub bill_no: u32,
    pub due_date: String,
    pub last_grace_date: String,
    pub fee_date: String,
    pub unpaid_due_cents: i64,
    pub expected_fee_cents: i64,
    pub charged_fee_cents: i64,
    /// `MATCHES` | `MISSING` | `TOO_HIGH` | `NOT_DUE`
    pub status: String,
}

/// An amount the servicing system asked the borrower for on `date`, to be checked against the contract (#154).
/// `dueDate` is for a statement sent before the due date: the bills due by then are counted too.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingAmountAsked {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub date: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_date: Option<String>,
    pub amount_cents: i64,
}

/// One checked `amountsAsked` row (#154).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServicingAmountAskedCheck {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub date: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_date: Option<String>,
    pub asked_cents: i64,
    /// Open bills due by `date` (or `dueDate`) plus unpaid fees, before that day's payments (capped at payoff when `dueDate` is absent or equal to `date`).
    pub expected_cents: i64,
    pub difference_cents: i64,
    /// `MATCHES` | `TOO_LOW` | `TOO_HIGH`
    pub status: String,
    /// `LATE_FEE_COUNTED_ON_BILL` when `!feesCountTowardDelinquency` and the amount is short by exactly the late-fee money already paid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
}

/// Summary of an applied `MODIFY` agreement (#99).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServicingModificationRecord {
    pub id: String,
    pub effective_date: String,
    pub first_due_date: String,
    pub new_principal_cents: i64,
    pub set_aside_cents: i64,
    pub annual_rate_pct: f64,
    pub payment_cents: i64,
    pub payments: u32,
    pub last_due_date: String,
    pub last_payment_cents: i64,
    pub total_remaining_interest_cents: i64,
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
        /// Optional first bill due date affected by the recalculated payment (#98).
        #[serde(default)]
        first_due_date: Option<String>,
        /// Bypass contract `rateFloorBps` (e.g., statutory SCRA or hardship cut, #145 Missing #2).
        #[serde(default)]
        ignore_floor: bool,
        /// Bypass contract `rateCapBps` (#145 Missing #2).
        #[serde(default)]
        ignore_cap: bool,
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
        /// Optional first bill due date affected by the recalculated payment (#98).
        #[serde(default)]
        first_due_date: Option<String>,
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
    /// Capitalize unpaid accrued interest (and optionally unpaid fees) into interest-bearing principal (#96).
    #[serde(rename_all = "camelCase")]
    AddToPrincipal {
        id: String,
        effective_date: String,
        #[serde(default)]
        entered_date: Option<String>,
        #[serde(default)]
        interest_cents: Option<AddToPrincipalAmount>,
        #[serde(default)]
        fees_cents: Option<AddToPrincipalAmount>,
        #[serde(default)]
        reason: String,
    },
    /// Defer part of principal (and optionally interest) into a non-interest-bearing set-aside balance due on the last bill or payoff (#96).
    #[serde(rename_all = "camelCase")]
    SetAside {
        id: String,
        effective_date: String,
        #[serde(default)]
        entered_date: Option<String>,
        #[serde(default)]
        principal_cents: i64,
        #[serde(default)]
        interest_cents: i64,
        #[serde(default)]
        due_on: SetAsideDueOn,
        #[serde(default)]
        reason: String,
    },
    /// Unified loan modification agreement specifying new terms in one entry (#99).
    #[serde(rename_all = "camelCase")]
    Modify {
        id: String,
        effective_date: String,
        #[serde(default)]
        entered_date: Option<String>,
        first_due_date: String,
        #[serde(default)]
        annual_rate_bps: Option<i64>,
        #[serde(default)]
        annual_rate_pct: Option<f64>,
        #[serde(default)]
        payments: Option<u32>,
        #[serde(default)]
        payment_cents: Option<i64>,
        #[serde(default)]
        unpaid_interest: ModifyUnpaidInterestRule,
        #[serde(default)]
        past_due_bills: ModifyPastDueBillsRule,
        #[serde(default)]
        set_aside_cents: Option<i64>,
        /// Bypass contract `rateFloorBps` when `MODIFY` sets a rate (#145 Missing #2).
        #[serde(default)]
        ignore_floor: bool,
        /// Bypass contract `rateCapBps` when `MODIFY` sets a rate (#145 Missing #2).
        #[serde(default)]
        ignore_cap: bool,
        #[serde(default)]
        reason: String,
    },
    /// Change the payment schedule frequency mid-loan (e.g., `MONTHLY` -> `BI_WEEKLY`, #145 Missing #5).
    #[serde(rename_all = "camelCase")]
    Frequency {
        id: String,
        effective_date: String,
        #[serde(default)]
        entered_date: Option<String>,
        payment_frequency: PaymentFrequency,
        first_due_date: String,
        #[serde(default)]
        due_day: Option<u8>,
        #[serde(default)]
        due_days: Option<[u8; 2]>,
        #[serde(default)]
        payments: Option<u32>,
        #[serde(default = "default_term_recalc")]
        payment: TermChangePaymentRule,
        #[serde(default)]
        payment_cents: Option<i64>,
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
    /// Optional remaining interest-only periods starting from `nextDueDate` (#81).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interest_only_periods_left: Option<u32>,
    /// Optional semi-monthly due-day pair `[d1, d2]` preserved across short months such as February (#85).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_days: Option<[u8; 2]>,
    /// Non-interest-bearing set-aside principal carried forward (#96).
    #[serde(default)]
    pub set_aside_cents: i64,
    /// Interest from a `SKIP` with `interest: 'NEXT_BILL'` waiting to be added to the next scheduled bill (#117).
    #[serde(default)]
    pub next_bill_deferred_interest_cents: i64,
    /// Interest from a `SKIP` with `interest: 'AT_END'` waiting to be added to the final scheduled bill (#117).
    #[serde(default)]
    pub at_end_deferred_interest_cents: i64,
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
    /// Refund timing mode: `CASH_REFUND` (default, forward-dated on `effectiveDate`) or
    /// `BACKDATED_REVERSAL` (subtracts from the payment before replay, #147).
    #[serde(default)]
    pub mode: RefundMode,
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
    /// Date on which the payment return became known / was entered (for `asKnownOnDate` queries; defaults to `returnedDate`, #84).
    #[serde(default)]
    pub return_entered_date: Option<String>,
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
            return_entered_date: None,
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

fn default_term_recalc() -> TermChangePaymentRule {
    TermChangePaymentRule::Recalculate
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
    /// Rebate method for unearned origination fee on early payoff (`NONE` default, `PRO_RATA_TIME`, `RULE_OF_78`, #145 Missing #4).
    #[serde(default)]
    pub origination_fee_rebate_method: OriginationFeeRebateMethod,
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
    /// Optional explicit first scheduled due date (`YYYY-MM-DD`, #91). Subsequent monthly bills use `dueDay` (or `firstDueDate.day`).
    #[serde(default)]
    pub first_due_date: Option<String>,
    /// Optional explicit monthly due day (`1..=31`, e.g. `31` with `firstDueDate: '2026-02-28'`, #91).
    #[serde(default)]
    pub due_day: Option<u8>,
    /// Optional explicit two due days for `SEMI_MONTHLY` loans (e.g. `[1, 15]` or `[15, 31]`, #91).
    #[serde(default)]
    pub due_days: Option<[u8; 2]>,
    /// When true, recalculates the post-interest-only amortizing payment from actual unpaid principal at the end of IO periods (#97).
    #[serde(default)]
    pub recalculate_after_interest_only: bool,
    /// Optional contract late-fee rule evaluated after grace days (#92).
    #[serde(default)]
    pub late_fee_rule: Option<ServicingLateFeeRule>,
    /// Amounts the servicing system asked the borrower for, checked into `report.amountsAsked` (#154).
    #[serde(default)]
    pub amounts_asked: Vec<ServicingAmountAsked>,
    /// Optional list of report sections to compute/return for memory-lean portfolio runs (#90).
    #[serde(default)]
    pub include: Option<Vec<ServicingReportSection>>,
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
            origination_fee_rebate_method: OriginationFeeRebateMethod::None,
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
            first_due_date: None,
            due_day: None,
            due_days: None,
            recalculate_after_interest_only: false,
            late_fee_rule: None,
            amounts_asked: Vec::new(),
            include: None,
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
    /// Exact annual interest rate percentage active for this bill (e.g. `11.987`, #104).
    #[serde(default)]
    pub annual_rate_pct: f64,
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
    /// Part of `totalPaidCents` that paid a late fee instead under `16 CFR § 444.4`.
    /// The bill stays closed, but the balance still includes this amount (#154).
    #[serde(default)]
    pub late_fee_credit_cents: i64,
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

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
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
    /// Active scheduled regular payment in force on `snapshotDate` after any `RATE`/`TERM`/`PAYMENT`/`MODIFY` changes (#83).
    #[serde(default)]
    pub current_payment_cents: i64,
    /// Unearned future scheduled interest paid early on an `AMORTIZED` loan (subtracted from payoff without reducing `remainingPrincipalCents`, #80).
    #[serde(default)]
    pub unearned_interest_paid_cents: i64,
    /// Non-interest-bearing principal/interest set aside via `SET_ASIDE` or `MODIFY`, due at maturity or payoff (#96).
    #[serde(default)]
    pub set_aside_cents: i64,
    /// Unearned origination fee rebate credited on early payoff or deducted from today's payoff quote (#145 Missing #4).
    #[serde(default)]
    pub origination_fee_rebate_cents: i64,
    /// Late-fee money that was also counted toward bills under `16 CFR § 444.4` (equals `sum(bills[].lateFeeCreditCents)`, #154).
    #[serde(default)]
    pub late_fee_credit_cents: i64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServicingEvaluationReport {
    pub core_version: String,
    pub loan_id: String,
    pub loan_name: String,
    pub snapshot_date: String,
    #[serde(default)]
    pub highlights: ServicingHighlights,
    #[serde(default)]
    pub summary: ServicingSummary,
    #[serde(default)]
    pub tila: TilaDisclosure,
    #[serde(default)]
    pub bills: Vec<ServicingBill>,
    #[serde(default)]
    pub deposit_traces: Vec<DepositAllocationTrace>,
    #[serde(default)]
    pub fee_ledger: Vec<ServicingFeeRecord>,
    #[serde(default)]
    pub interest_adjustments: Vec<ServicingInterestAdjustmentRecord>,
    #[serde(default)]
    pub accrual_lines: Vec<AccrualStretchLine>,
    #[serde(default)]
    pub closing_snapshot: ServicingOpeningState,
    #[serde(default)]
    pub markdown_explanation: String,
    /// Non-fatal input warnings (empty when all inputs were cleanly applied, #102).
    #[serde(default)]
    pub warnings: Vec<ServicingWarning>,
    /// Contract late-fee determinations when `lateFeeRule` is supplied (#92).
    #[serde(default)]
    pub late_fees: Vec<ServicingLateFeeCheck>,
    /// Applied `MODIFY` agreement summaries (#99).
    #[serde(default)]
    pub modifications: Vec<ServicingModificationRecord>,
    /// Checked `amountsAsked` rows (#154).
    #[serde(default)]
    pub amounts_asked: Vec<ServicingAmountAskedCheck>,
    /// Optional section filter from `input.include`; when `Some`, unrequested sections are omitted
    /// from serialized JSON instead of emitting zero-filled stubs (#145 Small #11).
    #[serde(skip)]
    pub(crate) included_sections: Option<Vec<ServicingReportSection>>,
}

impl Default for ServicingHighlights {
    fn default() -> Self {
        Self {
            billing_model: BillingModel::Amortized,
            allocation_strategy: AllocationStrategy::Fifo,
            is_paid_in_full: false,
            paid_off_date: None,
            is_past_due: false,
            days_past_due: 0,
            has_open_bills: false,
            open_bill_count: 0,
            has_overpayment: false,
            overpayment_cents: 0,
            has_rate_overrides: false,
            has_payment_overrides: false,
            has_balance_modifications: false,
            has_term_extension: false,
            has_fees: false,
            has_refunds: false,
            payment_frequency: PaymentFrequency::Monthly,
            has_interest_only: false,
            has_balloon: false,
            has_skipped_periods: false,
            has_due_date_overrides: false,
            has_pre_bill_days: false,
            accrual_suspended: false,
            is_canceled: false,
        }
    }
}

impl Serialize for ServicingEvaluationReport {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let wants = |sec: ServicingReportSection| -> bool {
            self.included_sections
                .as_ref()
                .is_none_or(|list| list.contains(&sec))
        };
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("coreVersion", &self.core_version)?;
        map.serialize_entry("loanId", &self.loan_id)?;
        map.serialize_entry("loanName", &self.loan_name)?;
        map.serialize_entry("snapshotDate", &self.snapshot_date)?;
        if wants(ServicingReportSection::Highlights) {
            map.serialize_entry("highlights", &self.highlights)?;
        }
        if wants(ServicingReportSection::Summary) {
            map.serialize_entry("summary", &self.summary)?;
        }
        if wants(ServicingReportSection::Tila) {
            map.serialize_entry("tila", &self.tila)?;
        }
        if wants(ServicingReportSection::Bills) {
            map.serialize_entry("bills", &self.bills)?;
        }
        if wants(ServicingReportSection::DepositTraces) {
            map.serialize_entry("depositTraces", &self.deposit_traces)?;
        }
        if wants(ServicingReportSection::FeeLedger) {
            map.serialize_entry("feeLedger", &self.fee_ledger)?;
        }
        if wants(ServicingReportSection::InterestAdjustments) {
            map.serialize_entry("interestAdjustments", &self.interest_adjustments)?;
        }
        if wants(ServicingReportSection::AccrualLines) {
            map.serialize_entry("accrualLines", &self.accrual_lines)?;
        }
        if wants(ServicingReportSection::ClosingSnapshot) {
            map.serialize_entry("closingSnapshot", &self.closing_snapshot)?;
        }
        if wants(ServicingReportSection::Markdown) {
            map.serialize_entry("markdownExplanation", &self.markdown_explanation)?;
        }
        if wants(ServicingReportSection::Warnings) {
            map.serialize_entry("warnings", &self.warnings)?;
        }
        if wants(ServicingReportSection::LateFees) {
            map.serialize_entry("lateFees", &self.late_fees)?;
        }
        if wants(ServicingReportSection::Modifications) {
            map.serialize_entry("modifications", &self.modifications)?;
        }
        if wants(ServicingReportSection::AmountsAsked)
            && (!self.amounts_asked.is_empty() || self.included_sections.is_some())
        {
            map.serialize_entry("amountsAsked", &self.amounts_asked)?;
        }
        map.end()
    }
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

/// Portfolio-wide balance roll-up across all succeeded loans (#90).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServicingPortfolioTotals {
    pub loan_count: usize,
    pub remaining_principal_cents: i64,
    pub set_aside_cents: i64,
    pub accrued_interest_cents: i64,
    pub unpaid_fees_cents: i64,
    pub total_past_due_cents: i64,
    pub payoff_quote_cents: i64,
}

/// Optional settings for batch `evaluateServicingPortfolio` calls (#90).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingPortfolioOptions {
    #[serde(default)]
    pub include: Option<Vec<ServicingReportSection>>,
}

/// Batch servicing result containing all loans plus error counts and roll-up totals without aborting on bad records (#40, #90).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServicingPortfolioReport {
    pub core_version: String,
    pub total_loans: usize,
    pub succeeded: usize,
    pub failed: usize,
    #[serde(default)]
    pub totals: ServicingPortfolioTotals,
    pub items: Vec<ServicingPortfolioItem>,
}

/// Advance one due date from `last` honoring monthly anchor day or semi-monthly `[d1, d2]` pair (#85, #91).
pub(crate) fn next_due_date_after(
    last: Ymd,
    freq: PaymentFrequency,
    monthly_anchor: u8,
    sm_pair: [u8; 2],
) -> Ymd {
    match freq {
        PaymentFrequency::Monthly => last.add_months(1, Some(monthly_anchor)),
        PaymentFrequency::SemiMonthly => PaymentFrequency::next_semi_monthly_on_pair(last, sm_pair, false),
        PaymentFrequency::BiWeekly => last.add_days(14),
        PaymentFrequency::Weekly => last.add_days(7),
    }
}

/// Format the two nearest scheduled due dates to `target` for actionable error messages (#102).
fn nearest_due_dates_hint(target: Ymd, due_dates: &[Ymd]) -> String {
    if due_dates.is_empty() {
        return "none".to_string();
    }
    let mut pairs: Vec<(i64, Ymd)> = due_dates
        .iter()
        .map(|&d| (d.days_between(target).abs(), d))
        .collect();
    pairs.sort_by_key(|&(dist, d)| (dist, d));
    pairs.dedup_by_key(|p| p.1);
    pairs
        .into_iter()
        .take(2)
        .map(|(_, d)| d.to_iso())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Validate that all non-empty IDs in a list are unique (#102).
fn validate_unique_ids<'a>(ids: impl IntoIterator<Item = &'a str>, list_name: &str) -> Result<(), String> {
    let mut seen: HashSet<&'a str> = HashSet::new();
    for id in ids {
        if !id.is_empty() && !seen.insert(id) {
            return Err(format!(
                "Duplicate id '{}' in {} (each item in {} must have a unique id)",
                id, list_name, list_name
            ));
        }
    }
    Ok(())
}

/// True iff a deposit's return is both known by `as_known_on` and effective on or before `snapshot` (#84).
pub(crate) fn deposit_returned_as_of(
    dep: &ServicingDeposit,
    snapshot: Ymd,
    as_known_on: Option<Ymd>,
) -> Result<bool, String> {
    let Some(rd_str) = dep.returned_date.as_deref().filter(|s| !s.trim().is_empty()) else {
        return Ok(false);
    };
    let rd = Ymd::parse(rd_str)
        .ok_or_else(|| format!("Invalid returnedDate on deposit {}: {}", dep.id, rd_str))?;
    let return_known = match dep.return_entered_date.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(red_str) => {
            let red = Ymd::parse(red_str).ok_or_else(|| {
                format!("Invalid returnEnteredDate on deposit {}: {}", dep.id, red_str)
            })?;
            as_known_on.is_none_or(|c| red <= c)
        }
        None => as_known_on.is_none_or(|c| rd <= c),
    };
    Ok(return_known && snapshot >= rd)
}

/// Extract a best-effort field path from a JSON object when `serde_json::from_value` fails (#103).
pub fn diagnose_json_value_error<T: serde::de::DeserializeOwned>(
    val: &serde_json::Value,
    prefix: &str,
) -> Result<T, String> {
    match serde_json::from_value::<T>(val.clone()) {
        Ok(parsed) => Ok(parsed),
        Err(top_err) => {
            let err_msg = top_err.to_string();
            let mut hint_path: Option<String> = None;
            if let Some(obj) = val.as_object() {
                // Probe common ServicingLoanInput / LoanCase nested arrays & objects to pin down exact path
                type JsonProbe = (&'static str, fn(&serde_json::Value) -> Result<(), String>);
                let probes: &[JsonProbe] = &[
                    ("deposits", |v| serde_json::from_value::<ServicingDeposit>(v.clone()).map(|_| ()).map_err(|e| e.to_string())),
                    ("fees", |v| serde_json::from_value::<ServicingDatedFee>(v.clone()).map(|_| ()).map_err(|e| e.to_string())),
                    ("changes", |v| serde_json::from_value::<ServicingChange>(v.clone()).map(|_| ()).map_err(|e| e.to_string())),
                    ("interestAdjustments", |v| serde_json::from_value::<ServicingInterestAdjustment>(v.clone()).map(|_| ()).map_err(|e| e.to_string())),
                    ("balanceModifications", |v| serde_json::from_value::<ServicingBalanceMod>(v.clone()).map(|_| ()).map_err(|e| e.to_string())),
                    ("rateOverrides", |v| serde_json::from_value::<ServicingRateOverride>(v.clone()).map(|_| ()).map_err(|e| e.to_string())),
                    ("paymentOverrides", |v| serde_json::from_value::<ServicingPaymentOverride>(v.clone()).map(|_| ()).map_err(|e| e.to_string())),
                    ("dueDateOverrides", |v| serde_json::from_value::<ServicingDueDateOverride>(v.clone()).map(|_| ()).map_err(|e| e.to_string())),
                    ("perTermFees", |v| serde_json::from_value::<ServicingFeeItem>(v.clone()).map(|_| ()).map_err(|e| e.to_string())),
                ];
                for &(key, check_fn) in probes {
                    if let Some(arr) = obj.get(key).and_then(|v| v.as_array()) {
                        for (idx, elem) in arr.iter().enumerate() {
                            if let Err(sub_e) = check_fn(elem) {
                                hint_path = Some(format!("{}[{}]: {}", key, idx, sub_e));
                                break;
                            }
                        }
                        if hint_path.is_some() {
                            break;
                        }
                    }
                }
                if hint_path.is_none() {
                    if let Some(op_v) = obj.get("opening") {
                        if !op_v.is_null() {
                            if let Err(sub_e) = serde_json::from_value::<ServicingOpeningState>(op_v.clone()) {
                                hint_path = Some(format!("opening: {}", sub_e));
                            }
                        }
                    }
                }
                if hint_path.is_none() {
                    if let Some(lf_v) = obj.get("lateFeeRule") {
                        if !lf_v.is_null() {
                            if let Err(sub_e) = serde_json::from_value::<ServicingLateFeeRule>(lf_v.clone()) {
                                hint_path = Some(format!("lateFeeRule: {}", sub_e));
                            }
                        }
                    }
                }
                // If error is a top-level invalid type, locate the specific key whose type doesn't match
                if hint_path.is_none() && err_msg.contains("invalid type:") {
                    let expected_num_fields = [
                        "principalCents",
                        "annualRateBps",
                        "annualRatePct",
                        "termMonths",
                        "termExtensionMonths",
                        "originationFeeCents",
                        "contractPaymentCents",
                        "interestOnlyPeriods",
                        "balloonPaymentCents",
                        "rateFloorBps",
                        "rateCapBps",
                        "preBillDays",
                        "smallBalanceCents",
                        "earlyPaymentWindowDays",
                        "dueDay",
                    ];
                    for k in expected_num_fields {
                        if let Some(v) = obj.get(k) {
                            if !v.is_null() && !v.is_number() {
                                hint_path = Some(format!("{}: {}", k, err_msg));
                                break;
                            }
                        }
                    }
                }
            }
            let detail = hint_path.unwrap_or(err_msg);
            if prefix.is_empty() {
                Err(detail)
            } else {
                Err(format!("{}: {}", prefix, detail))
            }
        }
    }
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
    if freq == PaymentFrequency::Monthly && periods <= 480 {
        if let Ok(pmt) = crate::fixed_monthly::try_level_payment_cents_millionths(
            principal_cents,
            rate_millionths,
            periods,
        ) {
            return pmt;
        }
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

/// Solve exact level payment in cents over real due dates using the single-pass annuity recurrence (#24, #98):
/// `g = prod_k (1 + r * f_k)`, `g_after_0 = prod_{k>=1} (1 + r * f_k)`, `a = sum_k prod_{j>k} (1 + r * f_j)`,
/// `pmt = round((P * g + U * g_after_0 - B) / a)`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn solve_level_payment_on_dates_with_unpaid_interest(
    principal_cents: i64,
    unpaid_interest_cents: i64,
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
    let ui = unpaid_interest_cents.max(0);
    let amort_p = (principal_cents - balloon_cents).max(0);
    if rate_millionths == 0 {
        let n = due_dates.len() as i64;
        return (amort_p + ui + n - 1) / n;
    }
    let r = (rate_millionths as f64) / 1_000_000.0;
    let mut g = 1.0_f64;
    let mut g_after_0 = 1.0_f64;
    let mut a = 0.0_f64;
    let mut prev = start;
    for (idx, &due) in due_dates.iter().enumerate() {
        let (yf_n, yf_d) = year_fraction_with_anchor(prev, due, conv, anchor_day, periods_per_year);
        let q = 1.0 + r * (yf_n as f64) / (yf_d as f64);
        g *= q;
        if idx > 0 {
            g_after_0 *= q;
        }
        a = a * q + 1.0;
        prev = due;
    }
    if !g.is_finite() || !g_after_0.is_finite() || !a.is_finite() || a <= 0.0 {
        return 0;
    }
    let pmt = ((principal_cents as f64) * g + (ui as f64) * g_after_0 - (balloon_cents as f64)) / a;
    if !pmt.is_finite() || pmt < 0.0 || pmt > (i64::MAX as f64) {
        return 0;
    }
    pmt.round() as i64
}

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
    solve_level_payment_on_dates_with_unpaid_interest(
        principal_cents,
        0,
        rate_millionths,
        start,
        due_dates,
        conv,
        anchor_day,
        periods_per_year,
        balloon_cents,
    )
}

/// The parts a payment pays, in order: its own `applyTo`, or the loan's (#141, #142).
pub(crate) fn payment_order(input: &ServicingLoanInput, dep: &ServicingDeposit) -> Vec<String> {
    if !dep.apply_to.is_empty() {
        dep.apply_to.clone()
    } else if input.allocation_strategy == AllocationStrategy::CustomOrder && !input.custom_waterfall.is_empty() {
        input.custom_waterfall.clone()
    } else {
        vec!["FEES".into(), "INTEREST".into(), "PRINCIPAL".into()]
    }
}

/// The cash a payment needs before the last of the principal is paid: the principal, and the fees and interest its order
/// pays first. `None` when the payment doesn't pay principal at all (#141, #142).
pub(crate) fn cash_to_clear_principal<S: AsRef<str>>(
    order: &[S],
    fees: i64,
    interest: i64,
    principal: i64,
) -> Option<i64> {
    let at = order.iter().position(|b| b.as_ref() == "PRINCIPAL")?;
    let first: i64 = order[..at]
        .iter()
        .map(|b| if b.as_ref() == "FEES" { fees } else { interest.max(0) })
        .sum();
    principal.checked_add(first)
}

/// `MONTHLY_ON_BALANCE`, a payment shortly before the next due date while something is overdue (#149):
/// the cash that settles what was due until today. The rest is a payment for the next bill, as if it
/// came in on its own later that day. `None` when the payment doesn't pay interest before principal,
/// or leaves out the bills' own fees.
pub(crate) fn cash_to_catch_up<S: AsRef<str>>(
    order: &[S],
    fees: i64,
    fees_of_bills: i64,
    interest: i64,
    due_without_fees: i64,
    loan: &ServicingLoanInput,
) -> Option<i64> {
    let at = |part: &str| order.iter().position(|b| b.as_ref() == part);
    let (int_at, prin_at) = (at("INTEREST")?, at("PRINCIPAL")?);
    let fees_ok = at("FEES").map_or(loan.per_term_fees.is_empty(), |f| f < int_at);
    if int_at > prin_at || !fees_ok {
        return None;
    }
    let (interest, due) = (interest.max(0), due_without_fees.max(0));
    if loan.fees_count_toward_delinquency {
        fees.checked_add(interest.max(due))
    } else {
        // A late fee taken out of a payment does not leave the bill open (#48, #66).
        Some(fees.checked_add(interest)?.max(fees_of_bills.checked_add(due)?))
    }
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

/// A payment applied to fees alone could never have reached a bill, so its fee money fills no gap there (#48, #122).
pub(crate) fn fees_only(dep: &ServicingDeposit) -> bool {
    !dep.apply_to.is_empty() && dep.apply_to.iter().all(|b| b == "FEES")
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
    /// Real ledger unpaid principal (`opening + mods - paid - forgiven - setAside`, #80).
    pub real_rem_prin: i64,
    /// Interest already collected on future bills not yet earned by `as_of` (#80).
    pub unearned_interest_paid: i64,
    /// Legacy net effective principal (`(real_rem_prin - unearned_interest_paid).max(0)`).
    pub effective_rem_prin: i64,
    pub total_unpaid_interest: i64,
    pub payoff_total: i64,
    pub prepaid_overpayment: i64,
    /// Unapplied interest credit exceeding owed interest, applied against principal/set-aside at payoff (#150).
    pub excess_int_credit: i64,
    /// Any remaining interest credit exceeding even principal + set-aside + interest (#150).
    pub unabsorbable_int_credit: i64,
}

/// A balance change and its date.
type DatedCents = (Ymd, i64);

/// Splits a period's balance changes into those already inside the bill's opening balance (the bill was rebuilt
/// after them) and those listed next to it in `balanceModCents`.
pub(crate) fn split_period_mods(period_mods: &[DatedCents], balance_mod_cents: i64) -> (&[DatedCents], &[DatedCents]) {
    for at in 0..=period_mods.len() {
        if period_mods[at..].iter().map(|m| m.1).sum::<i64>() == balance_mod_cents {
            return period_mods.split_at(at);
        }
    }
    period_mods.split_at(0)
}

#[allow(clippy::too_many_arguments)]
fn compute_amortized_payoff_as_of(
    as_of: Ymd,
    start: Ymd,
    opening_charged_through: Option<Ymd>,
    opening_stub_opt: Option<(Ymd, i64)>,
    opening_principal: i64,
    opening_unpaid_interest: i64,
    fee_pushed_interest: i64,
    io_overpaid_credit: i64,
    bal_mods: &[(Ymd, i64)],
    total_paid_principal: i64,
    forgiven_principal: i64,
    set_aside_cents: i64,
    capitalized_principal: i64,
    set_aside_from_principal: i64,
    unapplied_interest_credit: i64,
    principal_moves: &[(Ymd, i64)],
    amort_refund_moves: &[(Ymd, i64)],
    bills: &[ServicingBill],
    bill_dates: &[(Ymd, Ymd)],
    deferred_carried_after: &[i64],
    next_bill_carried_after: &[i64],
    at_end_carried_after: &[i64],
    opening_deferred_int: i64,
    opening_next_bill_int: i64,
    opening_at_end_int: i64,
    dated_fees: &[DatedFeeState],
    base_rate_m: i64,
    rate_overrides_m: &[(Ymd, i64)],
    conv: DayCountConvention,
    mode: RoundingMode,
    anchor_day: Option<u8>,
    anchor_schedule: &[(Ymd, u8)],
    periods_per_year: u32,
    is_io_bill: &[bool],
    amort_prin_timeline: &[(Ymd, i64)],
    mut trace: Option<&mut Vec<AccrualStretchLine>>,
) -> Result<AmortizedPayoffQuote, String> {
    let mut mod_as_of = 0i64;
    for &(md, amt) in bal_mods {
        if md <= as_of {
            mod_as_of = checked_add_i64(mod_as_of, amt, "modCentsAsOf")?;
        }
    }
    let gross_prin = checked_add_i64(
        checked_add_i64(opening_principal, mod_as_of, "remainingPrincipalCents")?,
        capitalized_principal,
        "remainingPrincipalCents",
    )?;
    let rem_prin = checked_sub_i64(
        checked_sub_i64(
            checked_sub_i64(gross_prin, total_paid_principal, "remainingPrincipalCents")?,
            forgiven_principal,
            "remainingPrincipalCents",
        )?,
        set_aside_from_principal,
        "remainingPrincipalCents",
    )?
    .max(0);

    let mut unpaid_fees = 0i64;
    let mut unpaid_billed_interest =
        checked_add_i64(opening_unpaid_interest, fee_pushed_interest, "unpaidBilledInterestCents")?;
    let mut last_billed_idx: Option<usize> = None;
    let mut remaining_future_prepaid = io_overpaid_credit.max(0);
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

    // Include all three waiting-skip-interest buckets (`NEXT_PAYMENTS`, `NEXT_BILL`, `AT_END`, #117).
    let mut deferred_unpaid = match last_billed_idx {
        Some(li) => checked_add_i64(
            checked_add_i64(
                deferred_carried_after[li],
                next_bill_carried_after.get(li).copied().unwrap_or(0),
                "waitingInterestCents",
            )?,
            at_end_carried_after.get(li).copied().unwrap_or(0),
            "waitingInterestCents",
        )?,
        None => checked_add_i64(
            checked_add_i64(opening_deferred_int, opening_next_bill_int, "waitingInterestCents")?,
            opening_at_end_int,
            "waitingInterestCents",
        )?,
    };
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
    // Issue #76, #80, #115: Accrue stub interest on the next scheduled bill's opening balance so the
    // daily payoff quote converges continuously to the scheduled bill (falling back to real principal
    // + prepaid principal past maturity or when the next bill has zero opening balance).
    let next_bill_idx = last_billed_idx.map_or(0, |i| i + 1);
    let mut mods_inside: Vec<(Ymd, i64)> = Vec::new();
    let mut mods_beside: Vec<(Ymd, i64)> = Vec::new();
    let stub_basis_prin = match bills.get(next_bill_idx) {
        Some(b) if rem_prin > 0 && b.opening_balance_cents > 0 => {
            let next_due = bill_dates[next_bill_idx].1;
            let is_last_next = next_bill_idx + 1 == bills.len();
            let in_period: Vec<(Ymd, i64)> = bal_mods
                .iter()
                .copied()
                .filter(|&(d, _)| d >= accrual_anchor && (d < next_due || (is_last_next && d == next_due)))
                .collect();
            let (inside, beside) = split_period_mods(&in_period, b.balance_mod_cents);
            mods_inside.extend(inside.iter().copied().filter(|&(d, _)| d <= as_of));
            mods_beside.extend(beside.iter().copied().filter(|&(d, _)| d <= as_of));
            mods_beside.extend(
                amort_refund_moves
                    .iter()
                    .copied()
                    .filter(|&(d, _)| d > accrual_anchor && d <= as_of),
            );
            b.opening_balance_cents
        }
        _ => {
            // No bill left to take the balance from: today's principal has every change so far in it.
            if rem_prin > 0 {
                mods_inside.extend(bal_mods.iter().copied().filter(|&(d, _)| d > accrual_anchor && d <= as_of));
                mods_inside.extend(
                    amort_refund_moves
                        .iter()
                        .copied()
                        .filter(|&(d, _)| d > accrual_anchor && d <= as_of),
                );
            }
            checked_add_i64(rem_prin, future_prepaid_principal, "amortStubBasisPrin")?
        }
    };
    // Issue #114: Principal moved inside `(accrual_anchor, as_of]` (`SET_ASIDE`, `ADD_TO_PRINCIPAL`)
    // counts strictly from its own effective date. So does an advance or a reduction.
    let mut moved: Vec<(Ymd, i64)> = principal_moves
        .iter()
        .copied()
        .filter(|&(d, _)| d > accrual_anchor && d <= as_of)
        .collect();
    moved.extend(mods_inside);
    let moved_sum: i64 = moved.iter().map(|m| m.1).sum();
    moved.extend(mods_beside);
    moved.sort_by_key(|&(d, _)| d);
    let (stub_gross, excess_future_prepaid) = if as_of > accrual_anchor && (stub_basis_prin > 0 || !moved.is_empty()) {
        // #145 Small #8: When handed off mid-period on an interest-only loan (`last_billed_idx.is_none()`),
        // preserve `opening.accrued_since_due_date_cents` for `[accrual_anchor, handoff_d)` and accrue
        // `[handoff_d, as_of]` on post-handoff principal (adjusted only for moves after `handoff_d`).
        let use_opening_stub = if last_billed_idx.is_none() {
            opening_stub_opt.filter(|&(hd, pre)| pre > 0 && hd > accrual_anchor && as_of >= hd)
        } else {
            None
        };
        let (mut held, mut seg_from, mut sg, iter_moved): (i64, Ymd, i64, Vec<(Ymd, i64)>) =
            if let Some((hd, pre_stub)) = use_opening_stub {
                let post_moved: Vec<(Ymd, i64)> = moved.into_iter().filter(|&(d, _)| d > hd).collect();
                (rem_prin, hd, pre_stub, post_moved)
            } else {
                ((stub_basis_prin - moved_sum).max(0), accrual_anchor, 0i64, moved)
            };
        if use_opening_stub.is_none()
            && is_io_bill.get(next_bill_idx).copied().unwrap_or(false)
            && !amort_prin_timeline.is_empty()
            && rem_prin > 0
        {
            // #145 Small #8: Match `refresh_io_bills` on IO loans by walking `amort_prin_timeline`
            // across `[accrual_anchor, as_of]` instead of dropping mid-period principal payments.
            let mut io_held = amort_prin_timeline
                .iter()
                .rev()
                .find(|&&(d, _)| d <= accrual_anchor)
                .map(|&(_, p)| p)
                .unwrap_or(stub_basis_prin);
            let mut io_from = accrual_anchor;
            sg = 0;
            for &(pd, np) in amort_prin_timeline {
                if pd > io_from && pd < as_of {
                    if io_held > 0 {
                        let (part, _) = accrue_across_rates_and_anchors(
                            io_held,
                            io_from,
                            pd,
                            base_rate_m,
                            rate_overrides_m,
                            conv,
                            mode,
                            anchor_day,
                            anchor_schedule,
                            periods_per_year,
                            trace.as_deref_mut(),
                            Some("Amortized stub accrual"),
                        )?;
                        sg = checked_add_i64(sg, part, "amortStubCents")?;
                    }
                    io_from = pd;
                    io_held = np;
                } else if pd == io_from {
                    io_held = np;
                }
            }
            if as_of > io_from && io_held > 0 {
                let (part, _) = accrue_across_rates_and_anchors(
                    io_held,
                    io_from,
                    as_of,
                    base_rate_m,
                    rate_overrides_m,
                    conv,
                    mode,
                    anchor_day,
                    anchor_schedule,
                    periods_per_year,
                    trace.as_deref_mut(),
                    Some("Amortized stub accrual"),
                )?;
                sg = checked_add_i64(sg, part, "amortStubCents")?;
            }
        } else {
            for (to, change) in iter_moved.into_iter().chain(std::iter::once((as_of, 0))) {
                if held > 0 && to > seg_from {
                    let (part, _) = accrue_across_rates_and_anchors(
                        held,
                        seg_from,
                        to,
                        base_rate_m,
                        rate_overrides_m,
                        conv,
                        mode,
                        anchor_day,
                        anchor_schedule,
                        periods_per_year,
                        trace.as_deref_mut(),
                        Some("Amortized stub accrual"),
                    )?;
                    sg = checked_add_i64(sg, part, "amortStubCents")?;
                }
                seg_from = to;
                held = checked_add_i64(held, change, "amortStubSegPrin")?.max(0);
            }
        }
        let offset = sg.min(remaining_future_prepaid);
        (sg - offset, remaining_future_prepaid - offset)
    } else {
        (0, remaining_future_prepaid)
    };

    let raw_total_unpaid_interest =
        checked_add_i64(unpaid_billed_interest, stub_gross, "accruedInterestToSnapshotCents")?;
    let net_unpaid_interest_signed =
        checked_sub_i64(raw_total_unpaid_interest, unapplied_interest_credit, "accruedInterestToSnapshotCents")?;
    let total_unpaid_interest = net_unpaid_interest_signed.max(0);
    let raw_excess_int_credit = (-net_unpaid_interest_signed).max(0);
    let gross_owed = checked_add_i64(
        checked_add_i64(
            checked_add_i64(rem_prin, set_aside_cents, "payoffQuoteCents")?,
            total_unpaid_interest,
            "payoffQuoteCents",
        )?,
        unpaid_fees,
        "payoffQuoteCents",
    )?;
    let payoff_before_int_credit = checked_sub_i64(gross_owed, excess_future_prepaid, "payoffQuoteCents")?;
    let excess_int_credit =
        raw_excess_int_credit.min((payoff_before_int_credit - unpaid_fees).max(0));
    let unabsorbable_int_credit = raw_excess_int_credit - excess_int_credit;
    let payoff_signed = checked_sub_i64(payoff_before_int_credit, excess_int_credit, "payoffQuoteCents")?;
    let payoff_total = payoff_signed.max(0);
    let prepaid_overpayment = (-payoff_before_int_credit).max(0);
    let effective_rem_prin = (rem_prin - excess_future_prepaid).max(0);

    Ok(AmortizedPayoffQuote {
        real_rem_prin: rem_prin,
        unearned_interest_paid: excess_future_prepaid,
        effective_rem_prin,
        total_unpaid_interest,
        payoff_total,
        prepaid_overpayment,
        excess_int_credit,
        unabsorbable_int_credit,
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
    /// Per spec (#106): while a temporary rate is active (`eff <= d && d < until`), it ALWAYS overrides
    /// any permanent rate (including same-day ties and permanent rates starting inside `[eff, until)`).
    /// Once `d >= until`, the latest permanent rate effective on or before `d` governs.
    pub(crate) fn contract_rate_at(
        &self,
        d: Ymd,
    ) -> (i64, Option<Ymd>, RateChangePaymentRule, Option<Ymd>) {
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
        if let Some((te, tu, tr, trule)) = best_temp {
            return (tr, Some(tu), trule, Some(te));
        }
        let (perm_eff, perm_rate, perm_rule) = self.permanent_rate_at(d);
        (perm_rate, None, perm_rule, perm_eff)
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

/// Move cash already counted on an interest-only bill above its new `total_due_cents` forward
/// onto subsequent bills (#119). Returns cents that were removed from IO `paid_interest_cents`
/// and either reclassified onto a later bill's `paid_principal_cents` or left over unapplied.
fn move_io_overpaid(b_list: &mut [ServicingBill], io_flags: &[bool], from: usize) -> i64 {
    let mut int_reclassified = 0i64;
    for i in from..b_list.len() {
        if !io_flags.get(i).copied().unwrap_or(false) {
            continue;
        }
        let mut extra = (b_list[i].paid_interest_cents - b_list[i].scheduled_interest_cents).max(0);
        if extra == 0 {
            continue;
        }
        b_list[i].paid_interest_cents -= extra;
        b_list[i].total_paid_cents -= extra;
        b_list[i].remaining_due_cents = (b_list[i].total_due_cents - b_list[i].total_paid_cents).max(0);
        let mut int_left = extra;
        for b in b_list.iter_mut().skip(i + 1) {
            if extra == 0 {
                break;
            }
            let take = extra.min(b.remaining_due_cents);
            let to_int = take.min((b.scheduled_interest_cents - b.paid_interest_cents).max(0));
            let to_prin = (take - to_int).min((b.scheduled_principal_cents - b.paid_principal_cents).max(0));
            let to_fees = take - to_int - to_prin;
            b.paid_interest_cents += to_int;
            b.paid_principal_cents += to_prin;
            b.paid_fees_cents += to_fees;
            b.total_paid_cents += take;
            b.remaining_due_cents -= take;
            int_left = (int_left - to_int).max(0);
            extra -= take;
        }
        int_reclassified = int_reclassified.saturating_add(int_left);
    }
    int_reclassified
}

/// Resolve effective base rate and mid-period rate transitions for `MONTHLY_ON_BALANCE` over `(from, to)`.
/// Returns `(has_mid_split, eff_base_rate_m, eff_transitions)` (#107):
/// - Under `periodLength == BY_DAYS`, splits on all rate transitions strictly inside `(from, to)`.
/// - Under `periodLength == WHOLE`, holds the contract rate active at `from` constant across `(from, to)`
///   and ONLY transitions between that contract rate and `0` on accrual suspension/resumption dates inside `(from, to)`.
///
/// When `agreed_cutoff` is `Some(c)`, suspensions dated `> c` are ignored (used by `#105` trial solver).
pub(crate) fn mob_period_rate_plan(
    timeline: &EffectiveRateTimeline,
    rate_overrides_m: &[(Ymd, i64)],
    effective_base_rate_m: i64,
    from: Ymd,
    to: Ymd,
    period_by_days: bool,
    agreed_cutoff: Option<Ymd>,
) -> (bool, i64, Vec<(Ymd, i64)>) {
    if period_by_days {
        let transitions: Vec<(Ymd, i64)> = rate_overrides_m
            .iter()
            .copied()
            .filter(|&(rd, _)| rd > from && rd < to)
            .collect();
        let has_mid = !transitions.is_empty();
        let base = rate_overrides_m
            .iter()
            .rev()
            .find(|&&(rd, _)| rd <= from)
            .map(|&(_, r)| r)
            .unwrap_or(effective_base_rate_m);
        return (has_mid, base, transitions);
    }
    let is_susp_at = |d: Ymd| -> bool {
        let mut best: Option<(Ymd, bool, bool)> = None;
        for &(eff, explicit, susp) in &timeline.suspensions {
            if eff <= d && agreed_cutoff.is_none_or(|c| eff <= c) {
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
        best.is_some_and(|(_, _, s)| s)
    };
    // Issue #118: Freeze contract rate at `agreed_cutoff` during trial payment solves.
    let contract_rate = timeline
        .contract_rate_at(agreed_cutoff.map_or(from, |c| from.min(c)))
        .0;
    let mut cur_susp = is_susp_at(from);
    let eff_base = if cur_susp { 0 } else { contract_rate };
    let mut susp_dates: Vec<Ymd> = timeline
        .suspensions
        .iter()
        .map(|&(d, _, _)| d)
        .filter(|&d| d > from && d < to && agreed_cutoff.is_none_or(|c| d <= c))
        .collect();
    susp_dates.sort();
    susp_dates.dedup();
    let mut transitions: Vec<(Ymd, i64)> = Vec::new();
    for sd in susp_dates {
        let next_susp = is_susp_at(sd);
        if next_susp != cur_susp {
            transitions.push((sd, if next_susp { 0 } else { contract_rate }));
            cur_susp = next_susp;
        }
    }
    let has_mid = !transitions.is_empty();
    (has_mid, eff_base, transitions)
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
        let raw_m = resolve_rate_millionths(r.annual_rate_bps, r.annual_rate_pct)?;
        let rm = clamp_rate_with_flags(input, raw_m, r.ignore_floor, r.ignore_cap);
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
                ignore_floor,
                ignore_cap,
                ..
            } => {
                if !event_known_on(entered_date, as_known_on)? {
                    continue;
                }
                let eff = Ymd::parse(effective_date)
                    .ok_or_else(|| format!("Invalid change effectiveDate: {}", effective_date))?;
                let raw_m = resolve_rate_millionths(*annual_rate_bps, *annual_rate_pct)?;
                let rm = clamp_rate_with_flags(input, raw_m, *ignore_floor, *ignore_cap);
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
            ServicingChange::Modify {
                effective_date,
                entered_date,
                annual_rate_bps,
                annual_rate_pct,
                ignore_floor,
                ignore_cap,
                ..
            } => {
                if !event_known_on(entered_date, as_known_on)? {
                    continue;
                }
                let eff = Ymd::parse(effective_date)
                    .ok_or_else(|| format!("Invalid MODIFY effectiveDate: {}", effective_date))?;
                if annual_rate_pct.is_some() || annual_rate_bps.is_some() {
                    let raw_m = resolve_rate_millionths(
                        annual_rate_bps.unwrap_or(0),
                        *annual_rate_pct,
                    )?;
                    let rm = clamp_rate_with_flags(input, raw_m, *ignore_floor, *ignore_cap);
                    // MODIFY handles its own schedule/payment rebuild directly (#99) and ends any prior
                    // overlapping temporary rate on `eff` so the explicit modification agreement governs (#106).
                    temporary.retain_mut(|(te, tu, _, _)| {
                        if *te == eff {
                            false
                        } else {
                            if *te < eff && eff < *tu {
                                *tu = eff;
                            }
                            true
                        }
                    });
                    permanent.push((eff, rm, true, RateChangePaymentRule::Keep));
                }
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

struct LateFeeCutoffItem {
    bill_idx: usize,
    bill_no: u32,
    due_ymd: Ymd,
    last_grace: Ymd,
    fee_date: Ymd,
    charged_fee_cents: i64,
    bill_total_due: i64,
    unpaid_after_grace: i64,
    expected_fee_cents: i64,
    needs_exact_probe: bool,
}

struct LateFeeCutoffHook<'a> {
    items: Vec<LateFeeCutoffItem>,
    next_idx: usize,
    rule: &'a ServicingLateFeeRule,
    rounding_mode: RoundingMode,
    auto_added_fees: Vec<ServicingDatedFee>,
}

fn calc_late_fee_amount(
    rule: &ServicingLateFeeRule,
    unpaid_after_grace: i64,
    bill_total_due: i64,
    rounding_mode: RoundingMode,
) -> Result<i64, String> {
    if unpaid_after_grace <= 0 {
        return Ok(0);
    }
    let calc = &rule.calculation;
    let raw = match calc.mode {
        LateFeeCalcMode::FlatCents => calc.flat_cents.unwrap_or(0).max(0),
        LateFeeCalcMode::PercentOfUnpaid => {
            let rm = if let Some(pct) = calc.rate_pct {
                (pct * 10_000.0).round() as i64
            } else {
                calc.rate_bps.unwrap_or(0).saturating_mul(100)
            };
            i128_to_i64_checked(
                round_rational(
                    (unpaid_after_grace as i128).saturating_mul(rm as i128),
                    1_000_000i128,
                    rounding_mode,
                ),
                "lateFeeCalc",
            )?
            .max(0)
        }
        LateFeeCalcMode::PercentOfInstallment => {
            let rm = if let Some(pct) = calc.rate_pct {
                (pct * 10_000.0).round() as i64
            } else {
                calc.rate_bps.unwrap_or(0).saturating_mul(100)
            };
            i128_to_i64_checked(
                round_rational(
                    (bill_total_due as i128).saturating_mul(rm as i128),
                    1_000_000i128,
                    rounding_mode,
                ),
                "lateFeeCalc",
            )?
            .max(0)
        }
    };
    let mut amt = raw;
    if let Some(min_c) = calc.min_cents {
        amt = amt.max(min_c.max(0));
    }
    if let Some(max_c) = calc.max_cents {
        amt = amt.min(max_c.max(0));
    }
    Ok(amt)
}

fn flush_late_fee_cutoffs(
    up_to: Option<Ymd>,
    hook: &mut LateFeeCutoffHook<'_>,
    bills: &[ServicingBill],
    bill_dates: &[(Ymd, Ymd)],
    live_principal: i64,
    dated_fees: &mut Vec<DatedFeeState>,
    is_amort: bool,
) -> Result<(), String> {
    while hook.next_idx < hook.items.len() {
        let last_grace = hook.items[hook.next_idx].last_grace;
        if let Some(eff) = up_to {
            if last_grace >= eff {
                break;
            }
        }
        let item = &mut hook.items[hook.next_idx];
        hook.next_idx += 1;
        let rem_on_grace = bills
            .get(item.bill_idx)
            .map_or(0, |b| b.remaining_due_cents);
        if rem_on_grace == 0 {
            item.unpaid_after_grace = 0;
            item.expected_fee_cents = 0;
            item.needs_exact_probe = false;
            continue;
        }
        let due_end = bill_dates.partition_point(|&(_, d)| d <= last_grace);
        let due_rem_sum: i64 = bills[..due_end]
            .iter()
            .map(|b| b.remaining_due_cents)
            .fold(0i64, |acc, v| acc.saturating_add(v));
        let has_later_nz = bills
            .get(item.bill_idx + 1..)
            .is_some_and(|tail| tail.iter().any(|b| b.total_due_cents > 0));
        let amort_ok = !is_amort
            || bills[due_end..]
                .iter()
                .all(|b| b.paid_interest_cents == 0);
        if live_principal > due_rem_sum && has_later_nz && amort_ok {
            item.unpaid_after_grace = rem_on_grace;
            item.expected_fee_cents = calc_late_fee_amount(
                hook.rule,
                rem_on_grace,
                item.bill_total_due,
                hook.rounding_mode,
            )?;
            item.needs_exact_probe = false;
            if hook.rule.apply_to_loan
                && item.expected_fee_cents > 0
                && item.charged_fee_cents == 0
            {
                hook.auto_added_fees.push(ServicingDatedFee {
                    id: format!("AUTO_LATE_{}", item.due_ymd.to_iso()),
                    effective_date: item.fee_date.to_iso(),
                    entered_date: None,
                    kind: DatedFeeKind::Late,
                    amount_cents: item.expected_fee_cents,
                    waived_date: None,
                    waive_entered_date: None,
                    label: format!("Auto-assessed late fee for bill due {}", item.due_ymd.to_iso()),
                    bill_due_date: Some(item.due_ymd.to_iso()),
                });
                if !hook.rule.anti_pyramiding {
                    let pos = dated_fees.partition_point(|df| df.effective_date <= item.fee_date);
                    dated_fees.insert(
                        pos,
                        DatedFeeState {
                            id: format!("AUTO_LATE_{}", item.due_ymd.to_iso()),
                            effective_date: item.fee_date,
                            amount_cents: item.expected_fee_cents,
                            kind: DatedFeeKind::Late,
                            waived_date: None,
                            paid_cents: 0,
                            paid_by: Vec::new(),
                        },
                    );
                }
            }
        } else {
            item.needs_exact_probe = true;
        }
    }
    Ok(())
}

fn can_use_single_pass_late_fee(input: &ServicingLoanInput) -> bool {
    input.changes.is_empty()
        && input.balance_modifications.is_empty()
        && input.interest_adjustments.is_empty()
        && input.rate_overrides.is_empty()
        && input.payment_overrides.is_empty()
        && input.due_date_overrides.is_empty()
        && input.opening.is_none()
        && input.small_balance_cents == 0
        && input.early_installments != EarlyInstallmentRule::OnDueDate
        && input.waterfall_scope != WaterfallScope::AllDueBills
        && !input.credit_unused_days_on_payoff
        && input
            .deposits
            .iter()
            .all(|d| d.returned_date.is_none() && d.refunds.is_empty() && !d.is_adhoc_refund)
        && input.fees.iter().all(|f| f.waived_date.is_none())
}

fn date_opt_in_window(s: &Option<String>, from: Ymd, through: Ymd) -> bool {
    match s {
        Some(raw) if !raw.trim().is_empty() => match Ymd::parse(raw) {
            Some(d) => d > from && d <= through,
            None => true, // Fail closed on unparseable date strings.
        },
        _ => false,
    }
}

fn date_str_in_window(raw: &str, from: Ymd, through: Ymd) -> bool {
    match Ymd::parse(raw) {
        Some(d) => d > from && d <= through,
        None => true, // Fail closed on unparseable date strings.
    }
}

fn clamp_rate_with_flags(
    input: &ServicingLoanInput,
    rm: i64,
    ignore_floor: bool,
    ignore_cap: bool,
) -> i64 {
    let mut out = rm;
    if !ignore_floor {
        if let Some(floor) = input.rate_floor_bps {
            out = out.max(floor.saturating_mul(100));
        }
    }
    if !ignore_cap {
        if let Some(cap) = input.rate_cap_bps {
            out = out.min(cap.saturating_mul(100));
        }
    }
    out.clamp(0, 10_000_000)
}

pub(crate) fn calc_origination_fee_rebate(
    method: OriginationFeeRebateMethod,
    origination_fee_cents: i64,
    start: Ymd,
    maturity: Option<Ymd>,
    due_dates: &[Ymd],
    as_of: Ymd,
    rounding_mode: RoundingMode,
) -> Result<i64, String> {
    if method == OriginationFeeRebateMethod::None || origination_fee_cents <= 0 {
        return Ok(0);
    }
    let Some(mat) = maturity else {
        return Ok(0);
    };
    if as_of >= mat {
        return Ok(0);
    }
    if as_of <= start {
        return Ok(origination_fee_cents);
    }
    match method {
        OriginationFeeRebateMethod::None => Ok(0),
        OriginationFeeRebateMethod::ProRataTime => {
            let total_days = start.days_between(mat);
            if total_days <= 0 {
                return Ok(0);
            }
            let rem_days = as_of.days_between(mat).clamp(0, total_days);
            let num = (origination_fee_cents as i128)
                .checked_mul(rem_days as i128)
                .ok_or_else(|| "originationFeeRebateCents overflow".to_string())?;
            i128_to_i64_checked(
                round_rational(num, total_days as i128, rounding_mode),
                "originationFeeRebateCents",
            )
            .map(|v| v.clamp(0, origination_fee_cents))
        }
        OriginationFeeRebateMethod::RuleOf78 => {
            let n = due_dates.len() as i128;
            if n <= 0 {
                return Ok(0);
            }
            let k = due_dates.iter().filter(|&&d| d > as_of).count() as i128;
            if k <= 0 {
                return Ok(0);
            }
            if k >= n {
                return Ok(origination_fee_cents);
            }
            let num = (origination_fee_cents as i128)
                .checked_mul(k)
                .and_then(|v| v.checked_mul(k + 1))
                .ok_or_else(|| "originationFeeRebateCents overflow".to_string())?;
            let den = n * (n + 1);
            i128_to_i64_checked(round_rational(num, den, rounding_mode), "originationFeeRebateCents")
                .map(|v| v.clamp(0, origination_fee_cents))
        }
    }
}

fn can_use_payoff_fast_path(input: &ServicingLoanInput, from: Ymd, through: Ymd) -> bool {
    if input.small_balance_cents != 0
        || input.credit_unused_days_on_payoff
        || input.late_fee_rule.is_some()
        || !input.changes.is_empty()
        || !input.rate_overrides.is_empty()
        || !input.interest_adjustments.is_empty()
        || input.opening.as_ref().is_some_and(|o| o.unpaid_interest_cents < 0)
        || (input.origination_fee_rebate_method != OriginationFeeRebateMethod::None
            && input.origination_fee_cents > 0)
    {
        return false;
    }
    for d in &input.deposits {
        if d.is_adhoc_refund
            || !d.refunds.is_empty()
            || date_str_in_window(&d.effective_date, from, through)
            || date_opt_in_window(&d.returned_date, from, through)
        {
            return false;
        }
    }
    for f in &input.fees {
        if date_str_in_window(&f.effective_date, from, through)
            || date_opt_in_window(&f.waived_date, from, through)
        {
            return false;
        }
    }
    for bm in &input.balance_modifications {
        if date_str_in_window(&bm.effective_date, from, through) {
            return false;
        }
    }
    for ia in &input.interest_adjustments {
        if date_str_in_window(&ia.effective_date, from, through) {
            return false;
        }
    }
    true
}

/// The loan is paid off: no later bill comes due, so its per-term fee is never charged.
fn drop_bill_fees_after_payoff(
    bills: &mut [ServicingBill],
    bill_dates: &[(Ymd, Ymd)],
    paid_off: Ymd,
    fees_count_toward_delinquency: bool,
) {
    for (b, &(_, due_ymd)) in bills.iter_mut().zip(bill_dates.iter()) {
        if due_ymd > paid_off {
            let unpaid = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
            if unpaid > 0 {
                b.scheduled_fees_cents -= unpaid;
                if fees_count_toward_delinquency {
                    b.total_due_cents = (b.total_due_cents - unpaid).max(b.total_paid_cents);
                    b.remaining_due_cents = b.total_due_cents - b.total_paid_cents;
                }
            }
        }
    }
}

fn sum_unpaid_fees_at(
    as_of: Ymd,
    bills: &[ServicingBill],
    bill_dates: &[(Ymd, Ymd)],
    dated_fees: &[DatedFeeState],
) -> Result<i64, String> {
    let mut unpaid = 0i64;
    for (b, &(_, due_ymd)) in bills.iter().zip(bill_dates.iter()) {
        if due_ymd <= as_of {
            unpaid = checked_add_i64(
                unpaid,
                (b.scheduled_fees_cents - b.paid_fees_cents).max(0),
                "unpaidFeesCents",
            )?;
        }
    }
    for df in dated_fees {
        if df.effective_date <= as_of && df.waived_date.is_none_or(|w| as_of < w) {
            unpaid = checked_add_i64(
                unpaid,
                (df.amount_cents - df.paid_cents).max(0),
                "unpaidFeesCents",
            )?;
        }
    }
    Ok(unpaid)
}

fn has_late_entered_event(loan: &ServicingLoanInput, prev_close: Ymd, entered_through: Ymd) -> bool {
    if entered_through <= prev_close {
        return false;
    }
    let is_late = |opt: &Option<String>| -> bool {
        match opt {
            Some(s) if !s.trim().is_empty() => match Ymd::parse(s) {
                Some(d) => d > prev_close,
                None => true, // Fail closed on unparseable enteredDate.
            },
            _ => false,
        }
    };
    for d in &loan.deposits {
        if is_late(&d.entered_date) || is_late(&d.return_entered_date) {
            return true;
        }
        if d.refunds.iter().any(|r| is_late(&r.entered_date)) {
            return true;
        }
    }
    for f in &loan.fees {
        if is_late(&f.entered_date) || is_late(&f.waive_entered_date) {
            return true;
        }
    }
    if loan.balance_modifications.iter().any(|b| is_late(&b.entered_date)) {
        return true;
    }
    if loan.interest_adjustments.iter().any(|a| is_late(&a.entered_date)) {
        return true;
    }
    if loan.rate_overrides.iter().any(|r| is_late(&r.entered_date)) {
        return true;
    }
    for ch in &loan.changes {
        let ent = match ch {
            ServicingChange::Skip { entered_date, .. }
            | ServicingChange::DueDate { entered_date, .. }
            | ServicingChange::Payment { entered_date, .. }
            | ServicingChange::Rate { entered_date, .. }
            | ServicingChange::Term { entered_date, .. }
            | ServicingChange::AccrualSuspend { entered_date, .. }
            | ServicingChange::AccrualResume { entered_date, .. }
            | ServicingChange::Forgive { entered_date, .. }
            | ServicingChange::ReAge { entered_date, .. }
            | ServicingChange::Cancel { entered_date, .. }
            | ServicingChange::AddToPrincipal { entered_date, .. }
            | ServicingChange::SetAside { entered_date, .. }
            | ServicingChange::Modify { entered_date, .. }
            | ServicingChange::Frequency { entered_date, .. } => entered_date,
        };
        if is_late(ent) {
            return true;
        }
    }
    false
}

pub fn evaluate_servicing_loan(input: &ServicingLoanInput) -> Result<ServicingEvaluationReport, String> {
    validate_amounts_asked(input)?;
    let mut report = evaluate_servicing_loan_inner(input, false, None, None)?;
    let wants_asked = input
        .include
        .as_ref()
        .is_none_or(|list| list.contains(&ServicingReportSection::AmountsAsked));
    if wants_asked && !input.amounts_asked.is_empty() {
        report.amounts_asked = check_amounts_asked(input)?;
    }
    Ok(report)
}

fn validate_amounts_asked(input: &ServicingLoanInput) -> Result<(), String> {
    if input.amounts_asked.is_empty() {
        return Ok(());
    }
    let effective_start = input
        .opening
        .as_ref()
        .map(|o| o.as_of.as_str())
        .unwrap_or(&input.start_date);
    let eff_start_y = Ymd::parse(effective_start)
        .ok_or_else(|| format!("Invalid loan start/opening date: {}", effective_start))?;
    for a in &input.amounts_asked {
        let d = Ymd::parse(&a.date)
            .ok_or_else(|| format!("Invalid amountsAsked date: {}", a.date))?;
        if d < eff_start_y {
            return Err(format!(
                "amountsAsked date {} precedes loan start date {}",
                a.date, effective_start
            ));
        }
        if !(0..=MAX_MONETARY_CENTS).contains(&a.amount_cents) {
            return Err(format!(
                "amountsAsked amount on {} must be 0..{}",
                a.date, MAX_MONETARY_CENTS
            ));
        }
        if let Some(t) = &a.due_date {
            Ymd::parse(t)
                .filter(|u| *u >= d)
                .ok_or_else(|| format!("Invalid amountsAsked dueDate: {}", t))?;
        }
    }
    Ok(())
}

/// Rebuilds the loan on each `amountsAsked` date, before that day's payments, and compares (#154).
fn check_amounts_asked(input: &ServicingLoanInput) -> Result<Vec<ServicingAmountAskedCheck>, String> {
    let snapshot = Ymd::parse(&input.snapshot_date);
    let mut out = Vec::new();
    for a in &input.amounts_asked {
        let d = Ymd::parse(&a.date)
            .ok_or_else(|| format!("Invalid amountsAsked date: {}", a.date))?;
        let until = match &a.due_date {
            Some(t) => Ymd::parse(t)
                .filter(|u| *u >= d)
                .ok_or_else(|| format!("Invalid amountsAsked dueDate: {}", t))?,
            None => d,
        };
        if snapshot.is_some_and(|s| d > s) {
            continue;
        }
        let mut day = input.clone();
        day.amounts_asked.clear();
        if day.late_fee_rule.as_ref().is_some_and(|r| !r.apply_to_loan) {
            day.late_fee_rule = None;
        }
        day.include = Some(vec![
            ServicingReportSection::Highlights,
            ServicingReportSection::Summary,
            ServicingReportSection::Bills,
            ServicingReportSection::FeeLedger,
        ]);
        day.snapshot_date = a.date.clone();
        day.deposits
            .retain(|p| Ymd::parse(&p.effective_date).is_some_and(|e| e < d));
        let r = evaluate_servicing_loan_inner(&day, true, None, None)?;
        let expected = if r.highlights.is_paid_in_full {
            0
        } else {
            let open: i64 = r
                .bills
                .iter()
                .filter(|b| Ymd::parse(&b.due_date).is_some_and(|e| e <= until))
                .map(|b| b.remaining_due_cents)
                .fold(0i64, i64::saturating_add);
            let raw = checked_add_i64(open, r.summary.unpaid_fees_cents, "amountsAskedExpectedCents")?;
            if until == d {
                raw.min(r.summary.payoff_quote_cents)
            } else {
                raw
            }
        };
        let difference = checked_sub_i64(a.amount_cents, expected, "amountsAskedDifferenceCents")?;
        let late_fees_paid: i64 = r.fee_ledger.iter().map(|f| f.paid_cents).sum();
        let counted_twice = late_fees_paid - r.summary.late_fee_credit_cents;
        let cause = (!input.fees_count_toward_delinquency
            && difference < 0
            && counted_twice > 0
            && -difference == counted_twice)
            .then(|| "LATE_FEE_COUNTED_ON_BILL".into());
        out.push(ServicingAmountAskedCheck {
            id: a.id.clone(),
            date: a.date.clone(),
            due_date: a.due_date.clone(),
            asked_cents: a.amount_cents,
            expected_cents: expected,
            difference_cents: difference,
            status: match difference.signum() {
                0 => "MATCHES",
                1 => "TOO_HIGH",
                _ => "TOO_LOW",
            }
            .into(),
            cause,
        });
    }
    Ok(out)
}

pub(crate) fn evaluate_servicing_loan_with_opts(
    input: &ServicingLoanInput,
    skip_projection: bool,
) -> Result<ServicingEvaluationReport, String> {
    evaluate_servicing_loan_inner(input, skip_projection, None, None)
}

fn evaluate_servicing_loan_inner(
    input: &ServicingLoanInput,
    skip_projection: bool,
    mut payoff_out: Option<(Ymd, &mut Option<Vec<PayoffScheduleDay>>)>,
    mut late_fee_hook: Option<&mut LateFeeCutoffHook<'_>>,
) -> Result<ServicingEvaluationReport, String> {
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

    // Report section projection helper (#90)
    let wants_section = |sec: ServicingReportSection| -> bool {
        match &input.include {
            None => true,
            Some(list) => list.contains(&sec),
        }
    };
    let mut warnings: Vec<ServicingWarning> = Vec::new();

    // Issue #102: reject snapshotDate before loan startDate (unless opening.asOf overrides below)
    if input.opening.is_none() && snapshot < start {
        return Err(format!(
            "snapshotDate {} precedes loan startDate {}",
            snapshot, start
        ));
    }
    if input
        .late_fee_rule
        .as_ref()
        .is_some_and(|r| r.max_occurrences_per_period > 1)
    {
        return Err(
            "lateFeeRule.maxOccurrencesPerPeriod must be 0 or 1 (at most one late fee per bill is supported)"
                .into(),
        );
    }

    // Issue #102: reject duplicate non-empty IDs within any input list
    validate_unique_ids(input.deposits.iter().map(|d| d.id.as_str()), "deposits")?;
    validate_unique_ids(input.fees.iter().map(|f| f.id.as_str()), "fees")?;
    validate_unique_ids(
        input.interest_adjustments.iter().map(|a| a.id.as_str()),
        "interestAdjustments",
    )?;
    validate_unique_ids(
        input.balance_modifications.iter().map(|b| b.id.as_str()),
        "balanceModifications",
    )?;
    validate_unique_ids(
        input.changes.iter().map(|ch| match ch {
            ServicingChange::Skip { id, .. }
            | ServicingChange::DueDate { id, .. }
            | ServicingChange::Payment { id, .. }
            | ServicingChange::Rate { id, .. }
            | ServicingChange::Term { id, .. }
            | ServicingChange::AccrualSuspend { id, .. }
            | ServicingChange::AccrualResume { id, .. }
            | ServicingChange::Forgive { id, .. }
            | ServicingChange::ReAge { id, .. }
            | ServicingChange::Cancel { id, .. }
            | ServicingChange::AddToPrincipal { id, .. }
            | ServicingChange::SetAside { id, .. }
            | ServicingChange::Modify { id, .. }
            | ServicingChange::Frequency { id, .. } => id.as_str(),
        }),
        "changes",
    )?;
    for dep in &input.deposits {
        validate_unique_ids(
            dep.refunds.iter().map(|r| r.id.as_str()),
            &format!("deposits[{}].refunds", dep.id),
        )?;
    }

    if let Some(ref rule) = input.late_fee_rule {
        for h in &rule.custom_holidays {
            Ymd::parse(h).ok_or_else(|| format!("Invalid lateFeeRule.customHolidays date: {}", h))?;
        }
    }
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
    // Issue #87: frequency-aware default early-payment window (15 Monthly, 7 SemiMonthly/BiWeekly, 3 Weekly)
    let early_window_days = input
        .early_payment_window_days
        .unwrap_or_else(|| input.payment_frequency.default_early_payment_window_days());
    if early_window_days > 365 {
        return Err("earlyPaymentWindowDays must be 0..=365".into());
    }

    // Issue #91: validate optional firstDueDate, dueDay, dueDays
    let first_due_ymd = match &input.first_due_date {
        Some(s) if !s.trim().is_empty() => {
            let d = Ymd::parse(s).ok_or_else(|| format!("Invalid firstDueDate: {}", s))?;
            if d <= start {
                return Err(format!(
                    "firstDueDate {} must be strictly after startDate {}",
                    d, start
                ));
            }
            Some(d)
        }
        _ => None,
    };
    if let Some(dd) = input.due_day {
        if !(1..=31).contains(&dd) {
            return Err(format!("dueDay {} must be 1..=31", dd));
        }
        if let Some(fd) = first_due_ymd {
            if input.payment_frequency == PaymentFrequency::Monthly {
                let expected = dd.min(days_in_month(fd.year, fd.month));
                if fd.day != expected {
                    return Err(format!(
                        "dueDay {} does not match firstDueDate {} (expected day {})",
                        dd, fd, expected
                    ));
                }
            }
        }
    }
    let normalized_input_due_days: Option<[u8; 2]> = match input.due_days {
        Some([a, b]) => {
            if !(1..=31).contains(&a) || !(1..=31).contains(&b) || a == b {
                return Err(format!(
                    "dueDays [{}, {}] must contain two distinct days in 1..=31",
                    a, b
                ));
            }
            Some([a.min(b), a.max(b)])
        }
        None => None,
    };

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

    // Issue #86: 40-year payment limit per frequency (480 Monthly, 960 SemiMonthly, 1040 BiWeekly, 2080 Weekly)
    let max_payments = input.payment_frequency.max_payments();
    let mut total_terms = input
        .term_months
        .checked_add(input.term_extension_months)
        .ok_or_else(|| "Total payments overflowed u32".to_string())?;
    if total_terms == 0 || total_terms > max_payments {
        return Err(format!(
            "Total payments must be 1..{} for {:?} (40-year limit)",
            max_payments, input.payment_frequency
        ));
    }
    if input.interest_only_periods >= total_terms {
        return Err("interestOnlyPeriods must be less than total payments".into());
    }
    let balloon_cents = input.balloon_payment_cents.unwrap_or(0);
    if balloon_cents < 0 || balloon_cents >= input.principal_cents {
        return Err("balloonPaymentCents must be >= 0 and < principalCents".into());
    }

    validate_bucket_list(&input.custom_waterfall, "customWaterfall")?;

    // Parse mid-life onboarding state (#35, #52, #69, #81, #85, #96) if present
    struct ParsedOpening<'a> {
        as_of: Ymd,
        next_due: Option<Ymd>,
        op: &'a ServicingOpeningState,
        unpaid_bills: Vec<(Ymd, i64, Option<i64>, Option<i64>)>,
        charged_through: Option<Ymd>,
        current_period_start: Option<Ymd>,
        exact_carry: Option<DsiExactCarry>,
        due_days: Option<[u8; 2]>,
    }
    let opening_parsed: Option<ParsedOpening<'_>> = if let Some(op) = &input.opening {
        let op_as_of = Ymd::parse(&op.as_of)
            .ok_or_else(|| format!("Invalid opening.asOf: {}", op.as_of))?;
        if snapshot < op_as_of {
            return Err(format!(
                "snapshotDate {} precedes opening.asOf {}",
                snapshot, op_as_of
            ));
        }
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
            || !(0..=MAX_MONETARY_CENTS).contains(&op.set_aside_cents)
            || !(0..=MAX_MONETARY_CENTS).contains(&op.next_bill_deferred_interest_cents)
            || !(0..=MAX_MONETARY_CENTS).contains(&op.at_end_deferred_interest_cents)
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
        let op_due_days = match op.due_days {
            Some([a, b]) => {
                if !(1..=31).contains(&a) || !(1..=31).contains(&b) || a == b {
                    return Err("opening.dueDays must contain two distinct days in 1..=31".into());
                }
                Some([a.min(b), a.max(b)])
            }
            None => None,
        };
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
        if op.payments_left > max_payments {
            return Err(format!(
                "opening.paymentsLeft must be 0..={} for {:?}",
                max_payments, input.payment_frequency
            ));
        }
        if let Some(io_l) = op.interest_only_periods_left {
            if op.payments_left > 0 && io_l > op.payments_left {
                return Err("opening.interestOnlyPeriodsLeft cannot exceed opening.paymentsLeft".into());
            }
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
            due_days: op_due_days,
        })
    } else {
        None
    };

    // Build order-independent two-list rate & suspension timeline (#65, #69, #99)
    let rate_timeline = build_effective_rate_timeline(input, base_rate_m, as_known_on, &clamp_rate_m)?;
    let effective_base_rate_m = rate_timeline.base_rate_m;
    let rate_overrides_m = rate_timeline.effective_schedule.clone();
    // Issue #145 Small #9 & #10: warn when floor/cap clamps a rate or opening overrides contract rate.
    if let Some(op) = &opening_parsed {
        let opening_rate_pct = op
            .op
            .permanent_annual_rate_pct
            .or_else(|| {
                if op.op.temporary_rate_until.is_none() {
                    op.op.current_annual_rate_pct
                } else {
                    None
                }
            });
        if let Some(o_pct) = opening_rate_pct {
            if let Ok(o_m) = resolve_rate_millionths(0, Some(o_pct)) {
                if clamp_rate_m(o_m) != base_rate_m {
                    warnings.push(ServicingWarning {
                        code: "OPENING_RATE_OVERRIDES_CONTRACT_RATE".into(),
                        id: None,
                        date: Some(op.op.as_of.clone()),
                        message: format!(
                            "opening rate ({:.4}%) overrides contract annual rate ({:.4}%).",
                            o_pct,
                            (base_rate_m as f64) / 10_000.0
                        ),
                    });
                }
            }
        }
    }
    let check_rate_clamp = |raw_m: i64,
                            id: Option<String>,
                            date: &str,
                            ignore_floor: bool,
                            ignore_cap: bool,
                            warnings: &mut Vec<ServicingWarning>| {
        if !ignore_floor {
            if let Some(floor) = input.rate_floor_bps {
                let floor_m = floor.saturating_mul(100);
                if raw_m < floor_m {
                    warnings.push(ServicingWarning {
                        code: "RATE_CLAMPED_TO_FLOOR".into(),
                        id: id.clone(),
                        date: Some(date.to_string()),
                        message: format!(
                            "Rate {:.4}% is below rateFloorBps ({} bps); raised to {:.4}%.",
                            (raw_m as f64) / 10_000.0,
                            floor,
                            (floor_m as f64) / 10_000.0
                        ),
                    });
                }
            }
        }
        if !ignore_cap {
            if let Some(cap) = input.rate_cap_bps {
                let cap_m = cap.saturating_mul(100);
                if raw_m > cap_m {
                    warnings.push(ServicingWarning {
                        code: "RATE_CLAMPED_TO_CAP".into(),
                        id,
                        date: Some(date.to_string()),
                        message: format!(
                            "Rate {:.4}% exceeds rateCapBps ({} bps); lowered to {:.4}%.",
                            (raw_m as f64) / 10_000.0,
                            cap,
                            (cap_m as f64) / 10_000.0
                        ),
                    });
                }
            }
        }
    };
    for ro in &input.rate_overrides {
        if !event_known_on(&ro.entered_date, as_known_on)? {
            continue;
        }
        if let Ok(raw_m) = resolve_rate_millionths(ro.annual_rate_bps, ro.annual_rate_pct) {
            check_rate_clamp(
                raw_m,
                None,
                &ro.effective_date,
                ro.ignore_floor,
                ro.ignore_cap,
                &mut warnings,
            );
        }
    }
    for ch in &input.changes {
        if let ServicingChange::Rate {
            id,
            effective_date,
            entered_date,
            annual_rate_bps,
            annual_rate_pct,
            ignore_floor,
            ignore_cap,
            ..
        } = ch
        {
            if !event_known_on(entered_date, as_known_on)? {
                continue;
            }
            if let Ok(raw_m) = resolve_rate_millionths(*annual_rate_bps, *annual_rate_pct) {
                check_rate_clamp(
                    raw_m,
                    Some(id.clone()),
                    effective_date,
                    *ignore_floor,
                    *ignore_cap,
                    &mut warnings,
                );
            }
        }
    }
    let mut rate_recalc_dates: HashMap<Ymd, RateChangePaymentRule> = HashMap::new();
    for &(d, _, _, rule) in &rate_timeline.permanent {
        rate_recalc_dates.insert(d, rule);
    }
    for &(d, u, _, rule) in &rate_timeline.temporary {
        rate_recalc_dates.insert(d, rule);
        rate_recalc_dates.insert(u, rule);
    }

    // Parse dated `changes` (#34, #40, #96, #98, #99) in chronological order, honoring `as_known_on` and `snapshot`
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
            | ServicingChange::Cancel { effective_date, entered_date, .. }
            | ServicingChange::AddToPrincipal { effective_date, entered_date, .. }
            | ServicingChange::SetAside { effective_date, entered_date, .. }
            | ServicingChange::Modify { effective_date, entered_date, .. }
            | ServicingChange::Frequency { effective_date, entered_date, .. } => (effective_date, entered_date),
        };
        if !event_known_on(entered, as_known_on)? {
            continue;
        }
        let eff = Ymd::parse(eff_str).ok_or_else(|| format!("Invalid change effectiveDate: {}", eff_str))?;
        parsed_changes.push(ParsedChange { eff, idx, change: ch });
    }
    parsed_changes.sort_by_key(|c| (c.eff, c.idx));

    // Lifecycle flags & dated forgiveness / cancellation / re-age / capitalization / set-aside / modify events
    let accrual_suspended_as_of_snapshot = rate_timeline.is_suspended_at(snapshot);
    let mut cancel_date_as_of: Option<Ymd> = None;
    let mut forgive_events: Vec<(Ymd, usize, i64, i64, i64, bool)> = Vec::new();
    let mut re_age_events: Vec<(Ymd, String, bool)> = Vec::new();
    #[derive(Clone, Debug)]
    struct AddToPrincipalEvent {
        eff: Ymd,
        _idx: usize,
        interest: Option<AddToPrincipalAmount>,
        fees: Option<AddToPrincipalAmount>,
    }
    #[derive(Clone, Debug)]
    struct SetAsideEvent {
        eff: Ymd,
        _idx: usize,
        principal_cents: i64,
        interest_cents: i64,
    }
    #[derive(Clone, Debug)]
    struct ModifyEvent {
        id: String,
        eff: Ymd,
        _idx: usize,
        first_due: Ymd,
        annual_rate_m: Option<i64>,
        payments: Option<u32>,
        payment_cents: Option<i64>,
        unpaid_interest: ModifyUnpaidInterestRule,
        past_due_bills: ModifyPastDueBillsRule,
        set_aside_cents: i64,
    }
    #[derive(Clone, Debug)]
    struct FrequencyEvent {
        id: String,
        eff: Ymd,
        _idx: usize,
        payment_frequency: PaymentFrequency,
        first_due: Ymd,
        due_day: Option<u8>,
        due_days: Option<[u8; 2]>,
        payments: Option<u32>,
        payment_rule: TermChangePaymentRule,
        payment_cents: Option<i64>,
    }
    let mut add_to_principal_events: Vec<AddToPrincipalEvent> = Vec::new();
    let mut set_aside_events: Vec<SetAsideEvent> = Vec::new();
    let mut modify_events: Vec<ModifyEvent> = Vec::new();
    let mut frequency_events: Vec<FrequencyEvent> = Vec::new();
    let mut rate_first_due_by_eff: HashMap<Ymd, Ymd> = HashMap::new();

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
            ServicingChange::ReAge {
                id,
                move_missed_to_end,
                ..
            } => {
                if pc.eff <= snapshot {
                    re_age_events.push((pc.eff, id.clone(), *move_missed_to_end));
                }
            }
            ServicingChange::Cancel { .. } if pc.eff <= snapshot && cancel_date_as_of.is_none() => {
                cancel_date_as_of = Some(pc.eff);
            }
            ServicingChange::AddToPrincipal {
                interest_cents,
                fees_cents,
                ..
            } => {
                if let Some(AddToPrincipalAmount::Cents(c)) = interest_cents {
                    if !(0..=MAX_MONETARY_CENTS).contains(c) {
                        return Err("ADD_TO_PRINCIPAL interestCents out of range".into());
                    }
                }
                if let Some(AddToPrincipalAmount::Cents(c)) = fees_cents {
                    if !(0..=MAX_MONETARY_CENTS).contains(c) {
                        return Err("ADD_TO_PRINCIPAL feesCents out of range".into());
                    }
                }
                if pc.eff <= snapshot {
                    add_to_principal_events.push(AddToPrincipalEvent {
                        eff: pc.eff,
                        _idx: pc.idx,
                        interest: *interest_cents,
                        fees: *fees_cents,
                    });
                }
            }
            ServicingChange::SetAside {
                principal_cents,
                interest_cents,
                ..
            } => {
                if !(0..=MAX_MONETARY_CENTS).contains(principal_cents)
                    || !(0..=MAX_MONETARY_CENTS).contains(interest_cents)
                {
                    return Err("SET_ASIDE amounts must be 0..MAX_MONETARY_CENTS".into());
                }
                if pc.eff <= snapshot {
                    set_aside_events.push(SetAsideEvent {
                        eff: pc.eff,
                        _idx: pc.idx,
                        principal_cents: *principal_cents,
                        interest_cents: *interest_cents,
                    });
                }
            }
            ServicingChange::Modify {
                id,
                first_due_date,
                annual_rate_bps,
                annual_rate_pct,
                payments,
                payment_cents,
                unpaid_interest,
                past_due_bills,
                set_aside_cents,
                ignore_floor,
                ignore_cap,
                ..
            } => {
                let fd = Ymd::parse(first_due_date)
                    .ok_or_else(|| format!("Invalid MODIFY firstDueDate: {}", first_due_date))?;
                if payments.is_none() && payment_cents.is_none() {
                    return Err(format!(
                        "MODIFY '{}' must provide payments, paymentCents, or both",
                        id
                    ));
                }
                if let Some(p) = *payments {
                    if p == 0 || p > max_payments {
                        return Err(format!(
                            "MODIFY '{}' payments {} must be 1..={} for {:?}",
                            id, p, max_payments, input.payment_frequency
                        ));
                    }
                }
                if let Some(pc_c) = *payment_cents {
                    if !(1..=MAX_MONETARY_CENTS).contains(&pc_c) {
                        return Err(format!("MODIFY '{}' paymentCents out of range", id));
                    }
                }
                let sa_val = set_aside_cents.unwrap_or(0);
                if !(0..=MAX_MONETARY_CENTS).contains(&sa_val) {
                    return Err(format!("MODIFY '{}' setAsideCents out of range", id));
                }
                let rate_m_opt = if annual_rate_pct.is_some() || annual_rate_bps.is_some() {
                    Some(clamp_rate_with_flags(
                        input,
                        resolve_rate_millionths(annual_rate_bps.unwrap_or(0), *annual_rate_pct)?,
                        *ignore_floor,
                        *ignore_cap,
                    ))
                } else {
                    None
                };
                if pc.eff <= snapshot {
                    modify_events.push(ModifyEvent {
                        id: id.clone(),
                        eff: pc.eff,
                        _idx: pc.idx,
                        first_due: fd,
                        annual_rate_m: rate_m_opt,
                        payments: *payments,
                        payment_cents: *payment_cents,
                        unpaid_interest: *unpaid_interest,
                        past_due_bills: *past_due_bills,
                        set_aside_cents: sa_val,
                    });
                }
            }
            ServicingChange::Frequency {
                id,
                payment_frequency,
                first_due_date,
                due_day,
                due_days,
                payments,
                payment,
                payment_cents,
                ..
            } => {
                let fd = Ymd::parse(first_due_date)
                    .ok_or_else(|| format!("Invalid FREQUENCY firstDueDate: {}", first_due_date))?;
                if fd <= pc.eff {
                    return Err(format!(
                        "FREQUENCY '{}' firstDueDate {} must be strictly after effectiveDate {}",
                        id, fd, pc.eff
                    ));
                }
                if let Some(dd) = *due_day {
                    if !(1..=31).contains(&dd) {
                        return Err(format!("FREQUENCY '{}' dueDay {} must be 1..=31", id, dd));
                    }
                    if *payment_frequency == PaymentFrequency::Monthly {
                        let exp = dd.min(days_in_month(fd.year, fd.month));
                        if fd.day != exp {
                            return Err(format!(
                                "FREQUENCY '{}' dueDay {} does not match firstDueDate {} (expected day {})",
                                id, dd, fd, exp
                            ));
                        }
                    }
                }
                let norm_dd = match *due_days {
                    Some([a, b]) => {
                        if !(1..=31).contains(&a) || !(1..=31).contains(&b) || a == b {
                            return Err(format!(
                                "FREQUENCY '{}' dueDays [{}, {}] must contain two distinct days in 1..=31",
                                id, a, b
                            ));
                        }
                        Some([a.min(b), a.max(b)])
                    }
                    None => None,
                };
                if let Some(p) = *payments {
                    let fmax = payment_frequency.max_payments();
                    if p == 0 || p > fmax {
                        return Err(format!(
                            "FREQUENCY '{}' payments {} must be 1..={} for {:?}",
                            id, p, fmax, payment_frequency
                        ));
                    }
                }
                if let Some(pc_c) = *payment_cents {
                    if !(1..=MAX_MONETARY_CENTS).contains(&pc_c) {
                        return Err(format!("FREQUENCY '{}' paymentCents out of range", id));
                    }
                }
                if pc.eff <= snapshot {
                    frequency_events.push(FrequencyEvent {
                        id: id.clone(),
                        eff: pc.eff,
                        _idx: pc.idx,
                        payment_frequency: *payment_frequency,
                        first_due: fd,
                        due_day: *due_day,
                        due_days: norm_dd,
                        payments: *payments,
                        payment_rule: *payment,
                        payment_cents: *payment_cents,
                    });
                }
            }
            ServicingChange::Rate { id, first_due_date, payment, .. } => {
                if let Some(s) = first_due_date.as_deref().filter(|s| !s.trim().is_empty()) {
                    let fd = Ymd::parse(s)
                        .ok_or_else(|| format!("Invalid RATE firstDueDate: {}", s))?;
                    if *payment == RateChangePaymentRule::ReduceByInterestSaved {
                        warnings.push(ServicingWarning {
                            code: "FIRST_DUE_DATE_IGNORED".into(),
                            id: Some(id.clone()),
                            date: Some(s.to_string()),
                            message: format!(
                                "RATE '{}' uses REDUCE_BY_INTEREST_SAVED (SCRA), which reduces payments immediately from effectiveDate; firstDueDate {} is ignored.",
                                id, s
                            ),
                        });
                    } else {
                        rate_first_due_by_eff.insert(pc.eff, fd);
                    }
                }
            }
            ServicingChange::AccrualResume { id, .. }
                if pc.eff <= snapshot && !rate_timeline.is_suspended_at(pc.eff.add_days(-1)) =>
            {
                warnings.push(ServicingWarning {
                    code: "ACCRUAL_RESUME_NOT_SUSPENDED".into(),
                    id: Some(id.clone()),
                    date: Some(pc.eff.to_iso()),
                    message: format!(
                        "ACCRUAL_RESUME '{}' on {} had no active accrual suspension before it.",
                        id, pc.eff
                    ),
                });
            }
            _ => {}
        }
    }
    // Same-day partial FORGIVE (forgiveRemaining: false) always precedes settlement FORGIVE (forgiveRemaining: true).
    forgive_events.sort_by_key(|&(eff, idx, _, _, _, f_rem)| (eff, f_rem, idx));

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

    // Determine canonical due day (Monthly) and due-day pair (SemiMonthly) (#85, #91)
    let orig_monthly_due_day = input
        .due_day
        .or_else(|| first_due_ymd.map(|d| d.day))
        .unwrap_or(start.day);
    let mut active_sm_pair = opening_parsed
        .as_ref()
        .and_then(|po| po.due_days)
        .or(normalized_input_due_days)
        .unwrap_or_else(|| {
            PaymentFrequency::default_semi_monthly_pair(
                first_due_ymd.map(|d| d.day).unwrap_or(start.day),
            )
        });
    let orig_sm_pair = normalized_input_due_days.unwrap_or_else(|| {
        PaymentFrequency::default_semi_monthly_pair(
            first_due_ymd.map(|d| d.day).unwrap_or(start.day),
        )
    });

    // Pre-build initial origination due-date schedule (before dated `changes` so TILA disclosure stays true to origination!)
    let mut orig_due_dates: Vec<Ymd> = Vec::with_capacity(total_terms as usize);
    let mut prev_orig_due = start;
    for period in 1..=total_terms {
        let generated_due = if let Some(fd) = first_due_ymd {
            if period == 1 {
                if input.payment_frequency == PaymentFrequency::SemiMonthly
                    && normalized_input_due_days.is_some()
                {
                    PaymentFrequency::next_semi_monthly_on_pair(fd, orig_sm_pair, true)
                } else {
                    fd
                }
            } else {
                match input.payment_frequency {
                    PaymentFrequency::Monthly => {
                        fd.add_months((period - 1) as i32, Some(orig_monthly_due_day))
                    }
                    PaymentFrequency::SemiMonthly => {
                        PaymentFrequency::next_semi_monthly_on_pair(prev_orig_due, orig_sm_pair, false)
                    }
                    PaymentFrequency::BiWeekly => fd.add_days((period - 1) as i64 * 14),
                    PaymentFrequency::Weekly => fd.add_days((period - 1) as i64 * 7),
                }
            }
        } else if input.payment_frequency == PaymentFrequency::SemiMonthly
            && normalized_input_due_days.is_some()
        {
            PaymentFrequency::next_semi_monthly_on_pair(prev_orig_due, orig_sm_pair, false)
        } else if input.payment_frequency == PaymentFrequency::Monthly && input.due_day.is_some() {
            start.add_months(period as i32, Some(orig_monthly_due_day))
        } else {
            input.payment_frequency.due_date_for_period(start, period)
        };
        let due = if opening_parsed.is_none() {
            due_override_map
                .get(&period)
                .copied()
                .unwrap_or(generated_due)
        } else {
            generated_due
        };
        if due <= prev_orig_due {
            return Err(format!(
                "Bill #{} dueDate {} must be strictly after previous period end {}",
                period, due, prev_orig_due
            ));
        }
        orig_due_dates.push(due);
        prev_orig_due = due;
    }

    let ppy_u32 = input.payment_frequency.periods_per_year_u32();
    // Issue #87: 30/360 Feb-EOM anchor applies ONLY to Monthly and SemiMonthly (never Weekly / BiWeekly)
    let use_anchor_for_conv = matches!(
        input.payment_frequency,
        PaymentFrequency::Monthly | PaymentFrequency::SemiMonthly
    ) || input.convention == DayCountConvention::ActualActualIcma;
    let first_due_anchor_day = if let Some(po) = &opening_parsed {
        po.op
            .current_period_anchor_day
            .or(po.op.due_day)
            .or_else(|| po.next_due.map(|d| d.day))
            .unwrap_or(orig_monthly_due_day)
    } else {
        orig_monthly_due_day
    };
    let orig_anchor_opt = if use_anchor_for_conv {
        Some(first_due_anchor_day)
    } else {
        None
    };

    // Active interest-only period count (honoring opening.interestOnlyPeriodsLeft, #81)
    let active_io_periods = if let Some(po) = &opening_parsed {
        po.op.interest_only_periods_left.unwrap_or(0)
    } else {
        input.interest_only_periods
    };

    // Solve origination regular payment (#24, #81, #82, #91):
    // 1. Honor explicit `contractPaymentCents` if provided.
    // 2. Otherwise for non-MOB loans with actual-day conventions, weekly/biweekly 30/360,
    //    explicit firstDueDate, or dueDateOverrides, solve exact level payment over real due dates
    //    (starting at the last IO due date when interestOnlyPeriods > 0, #82!).
    // 3. For equal-period schedules, use standard level payment formula.
    let amortizing_terms = if let Some(po) = &opening_parsed {
        if let Some(io_l) = po.op.interest_only_periods_left {
            if io_l > 0 && po.op.payments_left > io_l {
                (po.op.payments_left - io_l).max(1)
            } else {
                (total_terms - input.interest_only_periods).max(1)
            }
        } else {
            (total_terms - input.interest_only_periods).max(1)
        }
    } else {
        (total_terms - input.interest_only_periods).max(1)
    };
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
                | DayCountConvention::ThirtyActual
        ) || matches!(
            input.payment_frequency,
            PaymentFrequency::Weekly | PaymentFrequency::BiWeekly
        ) || first_due_ymd.is_some()
          || !due_override_map.is_empty());

    let initial_pmt = if let Some(cp) = input.contract_payment_cents {
        cp
    } else if use_real_dates_solver && skipped_set.is_empty() && opening_parsed.is_none() {
        let io_n = input.interest_only_periods as usize;
        let amort_start = if io_n > 0 {
            orig_due_dates[io_n - 1]
        } else {
            start
        };
        let amort_dates = &orig_due_dates[io_n..];
        solve_level_payment_on_dates(
            input.principal_cents,
            base_rate_m,
            amort_start,
            amort_dates,
            input.convention,
            orig_anchor_opt,
            ppy_u32,
            balloon_cents,
        )
    } else if let Some(po) = &opening_parsed {
        if po.op.interest_only_periods_left.is_some_and(|io_l| io_l > 0) && po.op.payments_left > active_io_periods {
            calc_pmt_equal(po.op.principal_cents, effective_base_rate_m, amortizing_terms)
        } else {
            calc_pmt_equal(input.principal_cents, base_rate_m, amortizing_terms)
        }
    } else {
        calc_pmt_equal(input.principal_cents, base_rate_m, amortizing_terms)
    };

    // Issue #139 & #145 Missing #1: classify per-term fees for TILA finance-charge inclusion.
    let assumed_fc_count = input
        .per_term_fees
        .iter()
        .filter(|f| f.fee_cents > 0 && f.finance_charge.is_none() && !is_late_per_term_fee(f))
        .count();
    if assumed_fc_count > 0 {
        warnings.push(ServicingWarning {
            code: "PER_TERM_FEE_FINANCE_CHARGE_ASSUMED".into(),
            id: None,
            date: None,
            message: format!(
                "{} perTermFees item(s) omit financeCharge; non-late per-term fees are included as finance charges in TILA disclosure (12 CFR § 1026.4(b)). Set financeCharge explicitly to suppress this warning.",
                assumed_fc_count
            ),
        });
    }

    // Build TILA disclosure strictly from origination terms (12 CFR § 1026.17(b) / #3 / #24 / #27 / #79 / #90 / #139 / #143)
    // Skip computing TILA when `include` omits `TILA` and `MARKDOWN_EXPLANATION` (#90)!
    let need_tila = wants_section(ServicingReportSection::Tila)
        || wants_section(ServicingReportSection::Markdown);
    let tila = if need_tila {
        // Collect planned future advances disclosed at consummation (#145 Missing #6).
        let mut planned_advs: Vec<(Ymd, i64)> = Vec::new();
        for bm in &input.balance_modifications {
            if !bm.planned_at_origination || !event_known_on(&bm.entered_date, as_known_on)? {
                continue;
            }
            if bm.amount_cents <= 0 {
                continue;
            }
            let d = Ymd::parse(&bm.effective_date)
                .ok_or_else(|| format!("Invalid planned advance date: {}", bm.effective_date))?;
            if d < start {
                return Err(format!(
                    "Planned advance date {} precedes loan startDate {}",
                    d, start
                ));
            }
            planned_advs.push((d, bm.amount_cents));
        }
        planned_advs.sort_by_key(|&(d, _)| d);
        let mut adv_idx = 0usize;
        let mut tila_pmt = initial_pmt;
        let mut pending_tila_adv_recalc = false;
        let mut tila_rows: Vec<TilaPaymentRow> = Vec::with_capacity(orig_due_dates.len());
        let mut orig_bal = input.principal_cents;
        let mut orig_deferred = 0i64;
        let mut orig_prev = start;
        // Fees the contract charges with the bills: explicit `financeCharge`, else non-late `perTermFees` (12 CFR § 1026.4).
        let contract_fees: Vec<&ServicingFeeItem> = input
            .per_term_fees
            .iter()
            .filter(|f| f.finance_charge.unwrap_or_else(|| !is_late_per_term_fee(f)))
            .collect();
        let tila_buckets: Vec<&str> = if input.allocation_strategy == AllocationStrategy::CustomOrder
            && ["FEES", "INTEREST", "PRINCIPAL"]
                .iter()
                .all(|req| input.custom_waterfall.iter().any(|w| w == req))
        {
            input.custom_waterfall.iter().map(String::as_str).collect()
        } else {
            vec!["FEES", "INTEREST", "PRINCIPAL"]
        };
        let mut paid_bal = input.principal_cents;
        let mut int_owed = 0i64;
        let mut fee_owed = 0i64;
        for (idx, &due) in orig_due_dates.iter().enumerate() {
            let period = (idx + 1) as u32;
            let is_io = period <= input.interest_only_periods;
            // Issue #79 & #143: In MONTHLY_ON_BALANCE, TILA uses the exact same 1/ppy & `is_whole_period` rule as the bills!
            let interest_on_seg = |bal: i64, from_d: Ymd, to_d: Ymd| -> Result<i64, String> {
                if input.billing_model == BillingModel::MonthlyOnBalance {
                    let is_whole_std = input.payment_frequency.is_whole_period(
                        from_d,
                        to_d,
                        orig_monthly_due_day,
                        orig_sm_pair,
                    );
                    if input.partial_months.period_length_is_by_days() && !is_whole_std {
                        try_interest_cents_exact(
                            bal,
                            base_rate_m,
                            from_d,
                            to_d,
                            input.convention,
                            input.rounding_mode,
                            orig_anchor_opt,
                            ppy_u32,
                        )
                    } else {
                        let num = (bal as i128)
                            .checked_mul(base_rate_m as i128)
                            .ok_or_else(|| "TILA MOB interest overflow".to_string())?;
                        let den = (ppy_u32 as i128) * 1_000_000i128;
                        i128_to_i64_checked(round_rational(num, den, input.rounding_mode), "tilaMobInt")
                    }
                } else {
                    try_interest_cents_exact(
                        bal,
                        base_rate_m,
                        from_d,
                        to_d,
                        input.convention,
                        input.rounding_mode,
                        orig_anchor_opt,
                        ppy_u32,
                    )
                }
            };
            let mut period_advs: Vec<(Ymd, i64)> = Vec::new();
            while adv_idx < planned_advs.len()
                && (planned_advs[adv_idx].0 < due
                    || (idx + 1 == orig_due_dates.len() && planned_advs[adv_idx].0 == due))
            {
                period_advs.push(planned_advs[adv_idx]);
                adv_idx += 1;
            }
            let interest_with_advs = |start_bal: i64| -> Result<i64, String> {
                if period_advs.is_empty() {
                    return interest_on_seg(start_bal, orig_prev, due);
                }
                if input.billing_model == BillingModel::MonthlyOnBalance
                    && !input.partial_months.extra_principal_is_by_days()
                {
                    let adv_sum: i64 = period_advs.iter().map(|&(_, a)| a).sum();
                    return interest_on_seg(checked_add_i64(start_bal, adv_sum, "tilaBal")?, orig_prev, due);
                }
                let mut cur_b = start_bal;
                let mut cur_d = orig_prev;
                let mut acc = 0i64;
                for &(ad, aa) in &period_advs {
                    if ad > cur_d && cur_b > 0 {
                        acc = checked_add_i64(acc, interest_on_seg(cur_b, cur_d, ad)?, "tilaAdvInt")?;
                        cur_d = ad;
                    }
                    cur_b = checked_add_i64(cur_b, aa, "tilaBal")?;
                }
                if due > cur_d && cur_b > 0 {
                    acc = checked_add_i64(acc, interest_on_seg(cur_b, cur_d, due)?, "tilaAdvInt")?;
                }
                Ok(acc)
            };
            let orig_bal_before_adv = orig_bal;
            let paid_bal_before_adv = paid_bal;
            let adv_sum: i64 = period_advs.iter().map(|&(_, a)| a).sum();
            if adv_sum > 0 {
                orig_bal = checked_add_i64(orig_bal, adv_sum, "tilaOrigBal")?;
                paid_bal = checked_add_i64(paid_bal, adv_sum, "tilaPaidBal")?;
                if input.contract_payment_cents.is_none() {
                    pending_tila_adv_recalc = true;
                }
            }
            if pending_tila_adv_recalc && adv_sum == 0 && !is_io && period < total_terms {
                let rem_dates = &orig_due_dates[idx..];
                tila_pmt = if use_real_dates_solver {
                    solve_level_payment_on_dates(
                        orig_bal,
                        base_rate_m,
                        orig_prev,
                        rem_dates,
                        input.convention,
                        orig_anchor_opt,
                        ppy_u32,
                        balloon_cents,
                    )
                } else {
                    calc_pmt_equal(orig_bal, base_rate_m, rem_dates.len() as u32)
                };
                pending_tila_adv_recalc = false;
            }
            let p_int = interest_with_advs(orig_bal_before_adv)?;
            let total_int = checked_add_i64(p_int, orig_deferred, "tilaInterestCents")?;
            let (int_c, prin_c) = if period == total_terms {
                orig_deferred = 0;
                (total_int, orig_bal)
            } else if is_io {
                orig_deferred = 0;
                (total_int, 0)
            } else {
                // Issue #23: never disclose a regular bill above the contract/solved level payment
                let target_pmt = tila_pmt.max(0);
                let ib = total_int.min(target_pmt);
                orig_deferred = total_int - ib;
                let max_non_balloon = (orig_bal - balloon_cents).max(0);
                (ib, (target_pmt - ib).min(max_non_balloon))
            };
            let bill_c = checked_add_i64(int_c, prin_c, "tilaPaymentCents")?;
            let row = if contract_fees.is_empty() {
                (bill_c, prin_c, int_c, 0, orig_bal - prin_c)
            } else {
                let mut fee_c = 0i64;
                for f in contract_fees.iter().filter(|f| f.period == period) {
                    if !(0..=MAX_MONETARY_CENTS).contains(&f.fee_cents) {
                        return Err(format!("Per-term fee must be 0..{}", MAX_MONETARY_CENTS));
                    }
                    fee_c = checked_add_i64(fee_c, f.fee_cents, "tilaFeesCents")?;
                }
                fee_owed = checked_add_i64(fee_owed, fee_c, "tilaFeesCents")?;
                // AMORTIZED charges the scheduled interest; DSI/MOB charge interest on the balance really owed.
                let accrued = if input.billing_model == BillingModel::Amortized {
                    p_int
                } else {
                    interest_with_advs(paid_bal_before_adv)?
                };
                int_owed = checked_add_i64(int_owed, accrued, "tilaInterestCents")?;
                let owed = checked_add_i64(
                    checked_add_i64(fee_owed, int_owed, "tilaOwedCents")?,
                    paid_bal,
                    "tilaOwedCents",
                )?;
                let asked = if period == total_terms {
                    owed
                } else if input.fees_count_toward_delinquency {
                    checked_add_i64(bill_c, fee_c, "tilaPaymentCents")?.min(owed)
                } else {
                    bill_c.min(owed)
                };
                let mut rem = asked;
                let (mut fee_paid, mut int_paid, mut prin_paid) = (0i64, 0i64, 0i64);
                for &bucket in &tila_buckets {
                    match bucket {
                        "FEES" => {
                            let take = fee_owed.min(rem);
                            fee_owed -= take;
                            fee_paid += take;
                            rem -= take;
                        }
                        "INTEREST" => {
                            let take = int_owed.min(rem);
                            int_owed -= take;
                            int_paid += take;
                            rem -= take;
                        }
                        "PRINCIPAL" => {
                            let take = paid_bal.min(rem);
                            paid_bal -= take;
                            prin_paid += take;
                            rem -= take;
                        }
                        _ => {}
                    }
                }
                (asked, prin_paid, int_paid, fee_paid, paid_bal)
            };
            orig_bal = (orig_bal - prin_c).max(0);
            tila_rows.push(TilaPaymentRow {
                payment_number: period,
                payment_date: due.to_iso(),
                payment_amount_cents: row.0,
                principal_cents: row.1,
                interest_cents: row.2,
                fees_cents: row.3,
                balance_cents: row.4.max(0),
            });
            orig_prev = due;
        }
        generate_tila_disclosure_dated_multi_advance(
            start,
            input.principal_cents,
            input.origination_fee_cents,
            &planned_advs,
            tila_rows,
            input.payment_frequency.periods_per_year(),
        )?
    } else {
        TilaDisclosure::default()
    };

    // Build active servicing due-date schedule (applying onboarding #35/#81/#85 and dated `changes` #34/#85/#86/#91/#102)
    let mut active_due_dates: Vec<Ymd> = Vec::new();
    let mut active_change_ids: Vec<Vec<String>> = Vec::new();
    let mut period_anchor_days: Vec<u8> = Vec::new();
    let mut schedule_start = start;
    let mut initial_balance = input.principal_cents;
    let mut bill_build_start_balance = input.principal_cents;
    let mut opening_unpaid_interest = 0i64;
    let mut opening_next_bill_int = 0i64;
    let mut opening_at_end_int = 0i64;
    let mut opening_deferred_int = 0i64;
    let mut opening_unpaid_fees = 0i64;
    let mut opening_set_aside_cents = 0i64;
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
        // The bills after the past-due ones are scheduled from the balance those would have left (#130).
        let mut past_due_principal = 0i64;
        for b in &op.unpaid_bills {
            let rp = match (b.remaining_principal_cents, b.remaining_interest_cents) {
                (Some(rp), _) => rp,
                (None, Some(ri)) => (b.remaining_cents - ri).max(0),
                (None, None) => b.remaining_cents,
            };
            past_due_principal = checked_add_i64(past_due_principal, rp, "openingPastDuePrincipal")?;
        }
        bill_build_start_balance =
            op.scheduled_principal_cents.unwrap_or((op.principal_cents - past_due_principal).max(0));
        opening_unpaid_interest = op.unpaid_interest_cents;
        opening_next_bill_int = op.next_bill_deferred_interest_cents;
        opening_at_end_int = op.at_end_deferred_interest_cents;
        if input.billing_model == BillingModel::Amortized
            && op.payments_left > 0
            && op.unpaid_interest_cents > 0
        {
            opening_deferred_int = op.unpaid_interest_cents;
            opening_unpaid_interest = 0;
        }
        opening_unpaid_fees = op.unpaid_fees_cents;
        opening_set_aside_cents = op.set_aside_cents;
        opening_charged_through = po.charged_through;
        opening_paid_ahead_cents = op.paid_ahead_cents;
        opening_exact_carry = po.exact_carry;
        onboarding_unpaid_count = po.unpaid_bills.len();
        let subsequent_due_day = op
            .due_day
            .or(input.due_day)
            .or_else(|| po.next_due.map(|d| d.day))
            .unwrap_or(start.day);
        let first_period_anchor = op.current_period_anchor_day.unwrap_or(subsequent_due_day);
        post_last_bill_anchor = subsequent_due_day;
        if input.payment_frequency == PaymentFrequency::SemiMonthly && po.due_days.is_none() && normalized_input_due_days.is_none() {
            if let Some(nd) = po.next_due {
                active_sm_pair = PaymentFrequency::default_semi_monthly_pair(subsequent_due_day.max(nd.day));
            }
        }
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
            let mut running_sm_prev = op_next_due;
            for k in 0..op.payments_left {
                let pno = k + 1;
                let default_d = if k == 0 {
                    op_next_due
                } else if input.payment_frequency == PaymentFrequency::Monthly {
                    op_next_due.add_months(k as i32, Some(subsequent_due_day))
                } else if input.payment_frequency == PaymentFrequency::SemiMonthly {
                    PaymentFrequency::next_semi_monthly_on_pair(running_sm_prev, active_sm_pair, false)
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
                running_sm_prev = d;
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

    // Re-solve initial_pmt for mid-life IO handoffs on real dates when no contractPaymentCents (#81, #82)
    let initial_pmt = if input.contract_payment_cents.is_none()
        && opening_parsed.is_some()
        && active_io_periods > 0
        && use_real_dates_solver
        && active_due_dates.len() > onboarding_unpaid_count + active_io_periods as usize
    {
        let io_end_idx = onboarding_unpaid_count + active_io_periods as usize - 1;
        let amort_start = active_due_dates[io_end_idx];
        let amort_dates = &active_due_dates[io_end_idx + 1..];
        solve_level_payment_on_dates(
            initial_balance,
            effective_base_rate_m,
            amort_start,
            amort_dates,
            input.convention,
            orig_anchor_opt,
            ppy_u32,
            balloon_cents,
        )
    } else {
        initial_pmt
    };

    // Track when each appended bill was added and when each skip was agreed (#105)
    let mut added_on: Vec<Ymd> = Vec::new();
    let mut skip_agreed_on: HashMap<u32, Ymd> = HashMap::new();
    // Apply structural dated changes (`SKIP`, `DUE_DATE`, `TERM`, `PAYMENT`) that never alter bills due before `effectiveDate` (#34, #85, #86, #98, #102)
    let mut dated_payment_changes: Vec<(String, Ymd, Ymd, Option<Ymd>, i64)> = Vec::new();
    let mut term_recalc_after: Vec<(Ymd, TermChangePaymentRule, String, Option<Ymd>)> = Vec::new();
    let mut applied_due_date_changes = 0usize;
    let mut applied_term_changes = 0usize;
    let mut applied_rate_changes = 0usize;
    let mut applied_payment_changes = 0usize;
    let mut dropped_skip_indices: HashSet<usize> = HashSet::new();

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
                let Some(pos) = active_due_dates.iter().position(|&d| d == target_due) else {
                    return Err(format!(
                        "SKIP '{}' dueDate {} is not a scheduled due date of this loan (nearest due dates: {})",
                        id,
                        target_due,
                        nearest_due_dates_hint(target_due, &active_due_dates)
                    ));
                };
                if target_due < pc.eff {
                    warnings.push(ServicingWarning {
                        code: "CHANGE_AFTER_DUE_DATE".into(),
                        id: Some(id.clone()),
                        date: Some(pc.eff.to_iso()),
                        message: format!(
                            "SKIP '{}' has effectiveDate {} after dueDate {} and was not applied. To apply a retroactive agreement, set effectiveDate to '{}' and enteredDate to '{}'.",
                            id, pc.eff, target_due, target_due, pc.eff
                        ),
                    });
                    continue;
                }
                // Issue #110: Check whether the target bill itself was actually paid in full before `pc.eff`
                // by running a lightweight Bills-only probe up to the day before `pc.eff` (without this skip
                // or any later/dropped change).
                let mut has_prior_payment = opening_paid_ahead_cents > 0;
                if !has_prior_payment {
                    for dep in &input.deposits {
                        if !event_known_on(&dep.entered_date, as_known_on)? {
                            continue;
                        }
                        let Ok(dep_eff) = Ymd::parse(&dep.effective_date).ok_or(()) else {
                            continue;
                        };
                        if dep.active
                            && !dep.is_adhoc_refund
                            && dep.amount_cents > 0
                            && dep_eff < pc.eff
                            && !deposit_returned_as_of(dep, snapshot, as_known_on)?
                        {
                            has_prior_payment = true;
                            break;
                        }
                    }
                }
                let already_paid = if has_prior_payment {
                    let probe_snap = if pc.eff > schedule_start {
                        pc.eff.add_days(-1)
                    } else {
                        schedule_start
                    };
                    let mut probe = input.clone();
                    probe.snapshot_date = probe_snap.to_iso();
                    probe.include = Some(vec![ServicingReportSection::Bills]);
                    if probe.late_fee_rule.as_ref().is_some_and(|r| !r.apply_to_loan) {
                        probe.late_fee_rule = None;
                    }
                    if pc.eff <= schedule_start {
                        probe.deposits.clear();
                    } else {
                        let mut kept_deps = Vec::with_capacity(input.deposits.len());
                        for dep in &input.deposits {
                            if !event_known_on(&dep.entered_date, as_known_on)? {
                                continue;
                            }
                            let Some(dep_eff) = Ymd::parse(&dep.effective_date) else {
                                continue;
                            };
                            if dep_eff >= pc.eff || deposit_returned_as_of(dep, snapshot, as_known_on)? {
                                continue;
                            }
                            let mut d_clone = dep.clone();
                            for r in &mut d_clone.refunds {
                                if event_known_on(&r.entered_date, as_known_on)? {
                                    if let Some(rd) = Ymd::parse(&r.effective_date) {
                                        if rd <= snapshot && rd > probe_snap {
                                            r.effective_date = probe_snap.to_iso();
                                        }
                                    }
                                }
                            }
                            kept_deps.push(d_clone);
                        }
                        probe.deposits = kept_deps;
                    }
                    let prior_change_idxs: HashSet<usize> = parsed_changes
                        .iter()
                        .filter(|other| {
                            (other.eff, other.idx) < (pc.eff, pc.idx)
                                && !dropped_skip_indices.contains(&other.idx)
                        })
                        .map(|other| other.idx)
                        .collect();
                    let mut kept_changes = Vec::with_capacity(prior_change_idxs.len());
                    for (ci, ch) in input.changes.iter().enumerate() {
                        if prior_change_idxs.contains(&ci) {
                            kept_changes.push(ch.clone());
                        }
                    }
                    probe.changes = kept_changes;
                    let probe_rep = evaluate_servicing_loan_with_opts(&probe, true)?;
                    probe_rep
                        .bills
                        .iter()
                        .find(|pb| pb.due_date == target_due.to_iso())
                        .is_some_and(|pb| {
                            pb.total_due_cents > 0
                                && pb.remaining_due_cents == 0
                                && pb.total_paid_cents > 0
                        })
                } else {
                    false
                };
                if already_paid {
                    dropped_skip_indices.insert(pc.idx);
                    warnings.push(ServicingWarning {
                        code: "SKIP_ALREADY_PAID".into(),
                        id: Some(id.clone()),
                        date: Some(target_due.to_iso()),
                        message: format!(
                            "SKIP '{}' targets dueDate {} which was already satisfied by prior payments.",
                            id, target_due
                        ),
                    });
                    continue;
                }
                let pno = (pos + 1) as u32;
                skipped_set.insert(pno);
                skip_interest_rule_by_period.insert(pno, *interest);
                skip_agreed_on.insert(pno, pc.eff);
                active_change_ids[pos].push(id.clone());
                if *extend_term {
                    if active_due_dates.len() >= max_payments as usize {
                        return Err(format!(
                            "SKIP '{}' with extendTerm exceeds the {} payment limit for {:?}",
                            id, max_payments, input.payment_frequency
                        ));
                    }
                    let last = *active_due_dates.last().unwrap();
                    let last_anchor = post_last_bill_anchor;
                    let next_d =
                        next_due_date_after(last, input.payment_frequency, last_anchor, active_sm_pair);
                    active_due_dates.push(next_d);
                    active_change_ids.push(vec![id.clone()]);
                    period_anchor_days.push(last_anchor);
                    added_on.push(pc.eff);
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
                let Some(pos) = active_due_dates.iter().position(|&d| d == target_due) else {
                    return Err(format!(
                        "DUE_DATE '{}' dueDate {} is not a scheduled due date of this loan (nearest due dates: {})",
                        id,
                        target_due,
                        nearest_due_dates_hint(target_due, &active_due_dates)
                    ));
                };
                if target_due < pc.eff {
                    warnings.push(ServicingWarning {
                        code: "CHANGE_AFTER_DUE_DATE".into(),
                        id: Some(id.clone()),
                        date: Some(pc.eff.to_iso()),
                        message: format!(
                            "DUE_DATE '{}' has effectiveDate {} after dueDate {} and was not applied. To apply a retroactive agreement, set effectiveDate to '{}' and enteredDate to '{}'.",
                            id, pc.eff, target_due, target_due, pc.eff
                        ),
                    });
                    continue;
                }
                applied_due_date_changes += 1;
                // Preserve prior anchor day for the transition period itself (B4: April 15 -> June 1 uses 15th),
                // then follow `target_anchor` for all subsequent bills (and after the last bill, #72 & #78)!
                let prev_anchor = period_anchor_days[pos];
                active_due_dates[pos] = new_due;
                active_change_ids[pos].push(id.clone());
                period_anchor_days[pos] = prev_anchor;
                post_last_bill_anchor = target_anchor;
                if input.payment_frequency == PaymentFrequency::SemiMonthly {
                    active_sm_pair = PaymentFrequency::default_semi_monthly_pair(target_anchor);
                }
                let mut prev_shifted = new_due;
                for k in (pos + 1)..active_due_dates.len() {
                    let step = (k - pos) as u32;
                    let shifted = if input.payment_frequency == PaymentFrequency::Monthly {
                        new_due.add_months(step as i32, Some(target_anchor))
                    } else if input.payment_frequency == PaymentFrequency::SemiMonthly {
                        PaymentFrequency::next_semi_monthly_on_pair(prev_shifted, active_sm_pair, false)
                    } else {
                        input.payment_frequency.due_date_for_period(new_due, step)
                    };
                    active_due_dates[k] = shifted;
                    active_change_ids[k].push(id.clone());
                    period_anchor_days[k] = target_anchor;
                    prev_shifted = shifted;
                }
            }
            ServicingChange::Term {
                id,
                add_payments,
                payment,
                first_due_date,
                ..
            } => {
                let new_len = active_due_dates
                    .len()
                    .checked_add(*add_payments as usize)
                    .ok_or_else(|| "TERM addPayments overflowed".to_string())?;
                if new_len > max_payments as usize {
                    return Err(format!(
                        "TERM '{}' adding {} payments would reach {} payments, exceeding the {} payment limit for {:?}",
                        id, add_payments, new_len, max_payments, input.payment_frequency
                    ));
                }
                let fd_opt = match first_due_date.as_deref().filter(|s| !s.trim().is_empty()) {
                    Some(s) => Some(
                        Ymd::parse(s).ok_or_else(|| format!("Invalid TERM firstDueDate: {}", s))?,
                    ),
                    None => None,
                };
                for _ in 0..*add_payments {
                    let last = *active_due_dates.last().unwrap_or(&schedule_start);
                    let last_anchor = post_last_bill_anchor;
                    let next_d =
                        next_due_date_after(last, input.payment_frequency, last_anchor, active_sm_pair);
                    active_due_dates.push(next_d);
                    active_change_ids.push(vec![id.clone()]);
                    period_anchor_days.push(last_anchor);
                    added_on.push(pc.eff);
                }
                if *add_payments > 0 {
                    applied_term_changes += 1;
                }
                term_recalc_after.push((pc.eff, *payment, id.clone(), fd_opt));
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
                applied_payment_changes += 1;
                dated_payment_changes.push((id.clone(), pc.eff, fd, ld, *payment_cents));
            }
            ServicingChange::Rate { id, until, .. } => {
                let until_d = until.as_ref().and_then(|s| Ymd::parse(s));
                applied_rate_changes += 1;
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

    // Build chronological ICMA / 30/360 anchor-day transition schedule (#53, #69, #72, #78, #87)
    let mut anchor_schedule: Vec<(Ymd, u8)> = Vec::new();
    let initial_anchor_day = period_anchor_days
        .get(onboarding_unpaid_count)
        .copied()
        .unwrap_or(first_due_anchor_day);
    if use_anchor_for_conv {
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
    }
    let effective_first_anchor = initial_anchor_day;
    let effective_anchor_opt = if use_anchor_for_conv {
        Some(effective_first_anchor)
    } else {
        None
    };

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

    // Parse dated fees (#33, #84) + opening unpaid fees (#35)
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
        // Issue #84: honor `waiveEnteredDate` (or fall back to `waivedDate`) under `asKnownOnDate`
        let waive_entered_ymd = match f.waive_entered_date.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(s) => Some(
                Ymd::parse(s).ok_or_else(|| format!("Invalid fee waiveEnteredDate for {}: {}", f.id, s))?,
            ),
            None => None,
        };
        let waived = match f.waived_date.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(s) => {
                let wd = Ymd::parse(s)
                    .ok_or_else(|| format!("Invalid fee waivedDate for {}: {}", f.id, s))?;
                let known = match (as_known_on, waive_entered_ymd) {
                    (Some(cutoff), Some(wed)) => wed <= cutoff,
                    (Some(cutoff), None) => wd <= cutoff,
                    (None, _) => true,
                };
                if known { Some(wd) } else { None }
            }
            None => None,
        };
        let bill_due_date_opt = match f.bill_due_date.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(s) => {
                let _ = Ymd::parse(s)
                    .ok_or_else(|| format!("Invalid fee billDueDate for {}: {}", f.id, s))?;
                Some(s)
            }
            None => None,
        };
        let _ = bill_due_date_opt;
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
    let mut next_bill_carried_after: Vec<i64> = Vec::with_capacity(total_terms as usize);
    let mut at_end_carried_after: Vec<i64> = Vec::with_capacity(total_terms as usize);
    let mut is_io_bill: Vec<bool> = Vec::with_capacity(total_terms as usize);
    let mut deferred_interest: i64 = opening_deferred_int;
    let mut skip_next_bill_add: i64 = opening_next_bill_int;
    let mut skip_at_end_interest: i64 = opening_at_end_int;
    let mut skipped_month_int: Vec<i64> = vec![0; active_due_dates.len()];
    let mut waived_skip_intervals: Vec<(Ymd, Ymd)> = Vec::new();
    let mut at_end_skip_intervals: Vec<(Ymd, Ymd)> = Vec::new();
    let mob_period_by_days_sched = input.partial_months.period_length_is_by_days();
    let mob_extra_by_days_sched = input.partial_months.extra_principal_is_by_days();

    let mut applied_term_recalcs: HashSet<usize> = HashSet::new();
    let mut mod_idx = 0usize;
    while mod_idx < bal_mods.len() && bal_mods[mod_idx].0 < schedule_start {
        mod_idx += 1;
    }

    for (idx, &due) in active_due_dates.iter().enumerate() {
        let period = (idx + 1) as u32;
        let anchor_d = period_anchor_days[idx];
        let anchor_d_opt = if use_anchor_for_conv { Some(anchor_d) } else { None };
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
                deferred_carried_after.push(opening_deferred_int);
                next_bill_carried_after.push(opening_next_bill_int);
                at_end_carried_after.push(opening_at_end_int);
                is_io_bill.push(false);
                bills.push(ServicingBill {
                    bill_no: period,
                    period_start: due.to_iso(),
                    open_date: open_ymd.to_iso(),
                    due_date: due.to_iso(),
                    annual_rate_bps: (current_rate_m + 50) / 100,
                    annual_rate_pct: (current_rate_m as f64) / 10_000.0,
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
                    late_fee_credit_cents: 0,
                });
                continue;
            }
        }

        let period_start = prev_due;
        if due <= period_start {
            return Err(format!(
                "Bill #{} dueDate {} must be strictly after previous period end {}",
                period, due, period_start
            ));
        }

        let opening_before_mod = balance;
        let mut mod_delta = 0i64;
        let mut period_mods: Vec<(Ymd, i64)> = Vec::new();
        // #145 Small #2: A balance advance dated on a due date counts from the next bill onward (not the bill due that day).
        while mod_idx < bal_mods.len()
            && (bal_mods[mod_idx].0 < due
                || (idx + 1 == active_due_dates.len() && bal_mods[mod_idx].0 == due))
        {
            let (md, amt) = bal_mods[mod_idx];
            mod_idx += 1;
            if md <= snapshot {
                mod_delta = checked_add_i64(mod_delta, amt, "balanceModCents")?;
                period_mods.push((md, amt));
            }
        }

        let post_opening_idx_early = idx.saturating_sub(onboarding_unpaid_count) as u32;
        let is_io_early = post_opening_idx_early < active_io_periods && period < total_terms;
        let opening_mid_month_stub = if idx == onboarding_unpaid_count && is_io_early {
            opening_parsed.as_ref().and_then(|po| {
                if po.as_of <= period_start || po.as_of >= due {
                    return None;
                }
                let pre_stub = if input.billing_model == BillingModel::DailySimpleInterest {
                    let ub_int: i64 = po
                        .op
                        .unpaid_bills
                        .iter()
                        .map(|ub| ub.remaining_interest_cents.unwrap_or(ub.remaining_cents))
                        .sum();
                    (po.op.unpaid_interest_cents - ub_int).max(0)
                } else {
                    po.op.accrued_since_due_date_cents
                };
                if pre_stub > 0 {
                    Some((po.as_of, pre_stub, po.op.principal_cents))
                } else {
                    None
                }
            })
        } else {
            None
        };
        let mut period_accrued = 0i64;
        if let Some((handoff_d, pre_stub, post_handoff_prin)) = opening_mid_month_stub {
            // #145 Small #8: Preserve pre-handoff stub interest accrued in `[period_start, opening.asOf)`.
            let mut seg_bal = post_handoff_prin;
            let mut seg_cursor = handoff_d;
            period_accrued = pre_stub;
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
                            anchor_d_opt,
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
                    anchor_d_opt,
                    ppy_u32,
                    None,
                    None,
                )?;
                period_accrued = checked_add_i64(period_accrued, tail_int, "periodAccruedInterestCents")?;
            }
        } else if input.billing_model == BillingModel::MonthlyOnBalance {
            let bal_at_due = checked_add_i64(opening_before_mod, mod_delta, "openingBalanceCents")?.max(0);
            if bal_at_due > 0 {
                let (has_mid_split, eff_mob_base, eff_mob_rates) = mob_period_rate_plan(
                    &rate_timeline,
                    &rate_overrides_m,
                    effective_base_rate_m,
                    period_start,
                    due,
                    mob_period_by_days_sched,
                    None,
                );
                let is_whole_std = input.payment_frequency.is_whole_period(
                    period_start,
                    due,
                    anchor_d,
                    active_sm_pair,
                );
                if mob_extra_by_days_sched && period_mods.iter().any(|&(md, _)| md > period_start && md < due) {
                    let mut seg_bal = opening_before_mod;
                    let mut seg_cursor = period_start;
                    for (md, amt) in period_mods.iter().copied().chain(std::iter::once((due, 0))) {
                        if md > seg_cursor && seg_bal > 0 {
                            let (seg_int, _) = accrue_across_rates_exact(
                                seg_bal,
                                seg_cursor,
                                md,
                                eff_mob_base,
                                &eff_mob_rates,
                                input.convention,
                                input.rounding_mode,
                                anchor_d_opt,
                                ppy_u32,
                                None,
                                None,
                            )?;
                            period_accrued = checked_add_i64(period_accrued, seg_int, "periodAccruedInterestCents")?;
                        }
                        seg_cursor = md.max(seg_cursor);
                        seg_bal = checked_add_i64(seg_bal, amt, "segmentBalanceCents")?.max(0);
                    }
                } else if has_mid_split || (mob_period_by_days_sched && !is_whole_std) {
                    let (acc, _) = accrue_across_rates_exact(
                        bal_at_due,
                        period_start,
                        due,
                        eff_mob_base,
                        &eff_mob_rates,
                        input.convention,
                        input.rounding_mode,
                        anchor_d_opt,
                        ppy_u32,
                        None,
                        None,
                    )?;
                    period_accrued = acc;
                } else {
                    let num = (bal_at_due as i128)
                        .checked_mul(eff_mob_base as i128)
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
                            anchor_d_opt,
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
                    anchor_d_opt,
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

        // Check dated TERM recalculations strictly after `t_eff` (#98: NEVER alter a bill due on `t_eff` itself!)
        for (ti, (t_eff, t_rule, t_id, t_fd)) in term_recalc_after.iter().enumerate() {
            let starts_here = match t_fd {
                Some(fd) => due >= *fd,
                None => *t_eff < due,
            };
            if !applied_term_recalcs.contains(&ti) && starts_here {
                applied_term_recalcs.insert(ti);
                if *t_rule == TermChangePaymentRule::Recalculate && balance > 0 {
                    let non_io_start = idx.max(onboarding_unpaid_count + active_io_periods as usize);
                    let rem_dates = if non_io_start < active_due_dates.len() {
                        &active_due_dates[non_io_start..]
                    } else {
                        &active_due_dates[idx..]
                    };
                    let r_now = rate_timeline.contract_rate_at(*t_eff).0;
                    current_pmt = if use_real_dates_solver {
                        solve_level_payment_on_dates(
                            balance,
                            r_now,
                            period_start,
                            rem_dates,
                            input.convention,
                            anchor_d_opt,
                            ppy_u32,
                            balloon_cents,
                        )
                    } else {
                        calc_pmt_equal(balance, r_now, rem_dates.len() as u32)
                    };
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
        // A RATE change with its own `firstDueDate` (#98, #125) keeps billing the old payment until that date.
        let rate_waits = rate_rule == RateChangePaymentRule::Recalculate
            && new_rate_entry
                .and_then(|(d, _)| rate_first_due_by_eff.get(&d))
                .is_some_and(|&fd| due < fd);
        let rate_moved = new_rate_m != current_rate_m && !rate_waits;
        // Mid-period balance advances auto-recalculate immediately when no contractPaymentCents is set (#105).
        // Advances dated on a due date roll into the next bill (#145 Small #2).
        let recalc_mod_now = mod_delta != 0 && input.contract_payment_cents.is_none();
        let mut scra_interest_reduction = 0i64;
        if rate_moved || recalc_mod_now {
            if rate_moved && rate_rule == RateChangePaymentRule::ReduceByInterestSaved {
                // 50 U.S.C. § 3937(a) SCRA payment reduction: reduce payment by exact interest forgiven this period
                let old_int = try_interest_cents_exact(
                    balance,
                    current_rate_m,
                    period_start,
                    due,
                    input.convention,
                    input.rounding_mode,
                    anchor_d_opt,
                    ppy_u32,
                )?;
                scra_interest_reduction = (old_int - period_accrued).max(0);
            } else if (rate_moved && rate_rule == RateChangePaymentRule::Recalculate)
                || recalc_mod_now
            {
                let rem_dates = &active_due_dates[idx..];
                if balance > 0 && !rem_dates.is_empty() {
                    current_pmt = if use_real_dates_solver {
                        solve_level_payment_on_dates(
                            balance,
                            new_rate_m,
                            period_start,
                            rem_dates,
                            input.convention,
                            anchor_d_opt,
                            ppy_u32,
                            balloon_cents,
                        )
                    } else {
                        calc_pmt_equal(balance, new_rate_m, rem_dates.len() as u32)
                    };
                }
            }
            if rate_rule != RateChangePaymentRule::ReduceByInterestSaved && !rate_waits {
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
                    anchor_d_opt,
                    ppy_u32,
                )?;
                let new_int = try_interest_cents_exact(
                    balance,
                    scra_r,
                    period_start,
                    due,
                    input.convention,
                    input.rounding_mode,
                    anchor_d_opt,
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
        let post_opening_idx = idx.saturating_sub(onboarding_unpaid_count) as u32;
        let is_io = post_opening_idx < active_io_periods && period < total_terms;
        is_io_bill.push(is_io);

        let (scheduled_interest, scheduled_principal) = if is_skipped {
            skipped_month_int[idx] = period_accrued;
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
                (total_int, checked_add_i64(balance, opening_set_aside_cents, "finalBillPrincipal")?)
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
                let prin_billed = (target_pmt - int_billed).min(max_non_balloon);
                // The bill that pays the last of the principal also takes waiting `AT_END` interest, up to the payment (#128).
                let end_billed = if balance == prin_billed && balloon_cents == 0 && opening_set_aside_cents == 0 {
                    (target_pmt - int_billed - prin_billed).min(skip_at_end_interest)
                } else {
                    0
                };
                skip_at_end_interest -= end_billed;
                (checked_add_i64(int_billed, end_billed, "scheduledInterestCents")?, prin_billed)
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
        next_bill_carried_after.push(skip_next_bill_add);
        at_end_carried_after.push(skip_at_end_interest);
        bills.push(ServicingBill {
            bill_no: period,
            period_start: period_start.to_iso(),
            open_date: open_ymd.to_iso(),
            due_date: due.to_iso(),
            annual_rate_bps: (new_rate_m + 50) / 100,
            annual_rate_pct: (new_rate_m as f64) / 10_000.0,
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
            late_fee_credit_cents: 0,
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

    // Issue #68, #82, #97, #98, #105, #106: Unified live chronological recalculation / tail rebuild!
    // Changes already entered for a later date (e.g. temporary rate `until > snapshot`) belong in the bills too (#105).
    let last_bill_date = bill_dates
        .last()
        .map_or(snapshot, |&(_, d)| d.max(snapshot));
    let added_on = std::cell::RefCell::new(added_on);
    let skipped_set = std::cell::RefCell::new(skipped_set);
    let skipped_month_int = std::cell::RefCell::new(skipped_month_int);
    // Exact-date principal moves (`SET_ASIDE`, `ADD_TO_PRINCIPAL`, #114) that split the period by days.
    let principal_moves: std::cell::RefCell<Vec<(Ymd, i64)>> = std::cell::RefCell::new(Vec::new());
    // Non-rebuilt AMORTIZED forward cash refund principal moves: kept beside `b.opening_balance_cents` until rebuild (#147).
    let amort_refund_moves: std::cell::RefCell<Vec<(Ymd, i64)>> = std::cell::RefCell::new(Vec::new());
    // AMORTIZED: principal paid ahead since the last rebuild. The bills already listed keep their interest; a rebuild
    // turns these into `principal_moves`, so the month is charged on the higher balance up to the day it was paid.
    let amort_paid_ahead: std::cell::RefCell<Vec<(Ymd, i64)>> = std::cell::RefCell::new(Vec::new());
    let skip_rule_of_pno = |period: u32| {
        skip_interest_rule_by_period
            .get(&period)
            .copied()
            .unwrap_or(SkipInterestRule::NextPayments)
    };
    // Interest-only bills are written again from the real balance (#97, #131). What each one asks: its own month, the skipped
    // months right before it (`NEXT_BILL`, `NEXT_PAYMENTS`), less interest that was added to the principal, set aside or
    // forgiven. Bills closed by `RE_AGE` or `MODIFY` stay closed. `skipped_month_int` holds each month's own interest.
    let io_taken_off: std::cell::RefCell<HashMap<u32, i64>> = std::cell::RefCell::new(HashMap::new());
    let io_closed: std::cell::RefCell<HashSet<u32>> = std::cell::RefCell::new(HashSet::new());
    let io_end = std::cell::Cell::new(onboarding_unpaid_count + active_io_periods as usize);
    // Returns (what bill `bi` asks, skipped interest still waiting after it).
    let io_asks = |bi: usize, b_list: &[ServicingBill], io_flags: &[bool]| -> (i64, i64) {
        let own = skipped_month_int.borrow();
        let off = io_taken_off.borrow();
        let closed = io_closed.borrow();
        let (mut asked, mut waiting) = (0i64, opening_next_bill_int);
        for (i, b) in b_list
            .iter()
            .enumerate()
            .take(bi.saturating_add(1))
            .skip(onboarding_unpaid_count)
        {
            let no = b.bill_no;
            asked = 0;
            if !io_flags.get(i).copied().unwrap_or(false) {
                waiting = 0;
            } else if skipped_set.borrow().contains(&no) {
                if matches!(skip_rule_of_pno(no), SkipInterestRule::NextBill | SkipInterestRule::NextPayments) {
                    waiting += own.get(i).copied().unwrap_or(0);
                }
            } else {
                let need = own.get(i).copied().unwrap_or(0) + waiting - off.get(&no).copied().unwrap_or(0);
                asked = need.max(0);
                waiting = if closed.contains(&no) { 0 } else { need.min(0) };
            }
        }
        (asked, waiting)
    };
    // Interest that left the loan on `on` without being paid: `due` also lowers interest-only bills already due, the rest
    // comes off the next one.
    let io_take_off = |on: Ymd, cents: i64, due: bool, b_list: &mut [ServicingBill], bd_list: &[(Ymd, Ymd)]| {
        let mut left = cents;
        for (i, b) in b_list.iter_mut().enumerate() {
            if left <= 0 {
                break;
            }
            let is_io = i >= onboarding_unpaid_count && i < io_end.get();
            if bd_list[i].1 <= on {
                let take = left
                    .min((b.scheduled_interest_cents - b.paid_interest_cents).max(0))
                    .min(b.remaining_due_cents);
                if due && is_io && take > 0 {
                    b.scheduled_interest_cents -= take;
                    b.total_due_cents -= take;
                    b.remaining_due_cents -= take;
                    if b.remaining_due_cents == 0 {
                        b.days_past_due = 0;
                        b.status = "PAID".into();
                    }
                    *io_taken_off.borrow_mut().entry(b.bill_no).or_insert(0) += take;
                    left -= take;
                }
            } else if !skipped_set.borrow().contains(&b.bill_no) {
                if is_io {
                    *io_taken_off.borrow_mut().entry(b.bill_no).or_insert(0) += left;
                }
                break;
            }
        }
    };
    let sm_pair_cell = std::cell::Cell::new(active_sm_pair);
    let active_freq_cell = std::cell::Cell::new(input.payment_frequency);
    let period_freqs_cell = std::cell::RefCell::new(vec![input.payment_frequency; bills.len()]);
    let bal_mods_as_of_snapshot: Vec<(Ymd, i64)> = bal_mods
        .iter()
        .copied()
        .filter(|(d, _)| *d <= snapshot)
        .collect();

    #[derive(Clone, Debug)]
    struct LiveRecalcBatch {
        ev_date: Ymd,
        first_due_override: Option<Ymd>,
        recalc_payment: bool,
        scra_reduction: Option<(i64, i64)>, // (old_rate_m, new_rate_m)
    }
    let mut live_recalc_map: HashMap<Ymd, LiveRecalcBatch> = HashMap::new();
    fn ensure_batch(map: &mut HashMap<Ymd, LiveRecalcBatch>, d: Ymd) -> &mut LiveRecalcBatch {
        map.entry(d).or_insert(LiveRecalcBatch {
            ev_date: d,
            first_due_override: None,
            recalc_payment: false,
            scra_reduction: None,
        })
    }
    for &(t_eff, t_rule, _, t_fd) in &term_recalc_after {
        if t_eff <= last_bill_date {
            let b = ensure_batch(&mut live_recalc_map, t_eff);
            if t_rule == TermChangePaymentRule::Recalculate {
                b.recalc_payment = true;
            }
            if t_fd.is_some() {
                b.first_due_override = t_fd;
            }
        }
    }
    for &(d, _, _, rule) in &rate_timeline.permanent {
        // Per #106: if a permanent rate starts during a temporary rate, it takes effect when the temp ends.
        let eff_d = rate_timeline.contract_rate_at(d).1.unwrap_or(d);
        if eff_d <= last_bill_date {
            match rule {
                RateChangePaymentRule::Recalculate => {
                    let b = ensure_batch(&mut live_recalc_map, eff_d);
                    b.recalc_payment = true;
                    if eff_d == d {
                        if let Some(&fd) = rate_first_due_by_eff.get(&d) {
                            b.first_due_override = Some(fd);
                        }
                    }
                }
                RateChangePaymentRule::ReduceByInterestSaved => {
                    let prev_d = eff_d.add_days(-1);
                    let old_r = rate_timeline.contract_rate_at(prev_d).0;
                    let new_r = rate_timeline.contract_rate_at(eff_d).0;
                    let b = ensure_batch(&mut live_recalc_map, eff_d);
                    b.scra_reduction = Some((old_r, new_r));
                }
                RateChangePaymentRule::Keep => {}
            }
        }
    }
    for &(d, u, _, rule) in &rate_timeline.temporary {
        if d <= last_bill_date {
            match rule {
                RateChangePaymentRule::Recalculate => {
                    let b = ensure_batch(&mut live_recalc_map, d);
                    b.recalc_payment = true;
                    if let Some(&fd) = rate_first_due_by_eff.get(&d) {
                        b.first_due_override = Some(fd);
                    }
                }
                RateChangePaymentRule::ReduceByInterestSaved => {
                    let prev_d = d.add_days(-1);
                    let old_r = rate_timeline.contract_rate_at(prev_d).0;
                    let new_r = rate_timeline.contract_rate_at(d).0;
                    let b = ensure_batch(&mut live_recalc_map, d);
                    b.scra_reduction = Some((old_r, new_r));
                }
                RateChangePaymentRule::Keep => {}
            }
        }
        if u <= last_bill_date {
            match rule {
                RateChangePaymentRule::Recalculate | RateChangePaymentRule::ReduceByInterestSaved => {
                    let b = ensure_batch(&mut live_recalc_map, u);
                    b.recalc_payment = true;
                }
                RateChangePaymentRule::Keep => {}
            }
        }
    }
    // Issue #97: optional recalculation when interest-only period ends
    if input.recalculate_after_interest_only
        && active_io_periods > 0
        && onboarding_unpaid_count + (active_io_periods as usize) < bill_dates.len()
    {
        let io_end_due = bill_dates[onboarding_unpaid_count + (active_io_periods as usize) - 1].1;
        if io_end_due <= last_bill_date {
            let b = ensure_batch(&mut live_recalc_map, io_end_due);
            b.recalc_payment = true;
        }
    }
    // Issue #98: Any RE_AGE(moveMissedToEnd) also triggers a clean tail rebuild on its date so the old last bill
    // doesn't hold a premature remainder (and composes cleanly with same-day RATE/TERM/PAYMENT/SET_ASIDE/ADD_TO_PRINCIPAL)!
    for &(re_d, _, move_to_end) in &re_age_events {
        if move_to_end && re_d <= snapshot {
            ensure_batch(&mut live_recalc_map, re_d);
        }
    }
    // Issue #114: SET_ASIDE, ADD_TO_PRINCIPAL, and FORGIVE change what is owed, so future bills
    // keep their scheduled payment amount and the final bill absorbs the exact balance delta.
    for d in set_aside_events
        .iter()
        .map(|e| e.eff)
        .chain(add_to_principal_events.iter().map(|e| e.eff))
        .chain(
            forgive_events
                .iter()
                .filter(|e| e.2 > 0 || (e.3 > 0 && input.billing_model != BillingModel::Amortized))
                .map(|e| e.0),
        )
    {
        if d <= snapshot {
            ensure_batch(&mut live_recalc_map, d);
        }
    }
    let mut live_recalc_batches: Vec<LiveRecalcBatch> = live_recalc_map.into_values().collect();
    live_recalc_batches.sort_by_key(|b| b.ev_date);

    let mut active_regular_pmt = initial_pmt;
    let mut set_aside_cents = opening_set_aside_cents;
    let mut total_capitalized_principal_cents = 0i64;
    let mut total_set_aside_from_principal_cents = 0i64;
    let mut total_set_aside_from_interest_cents = 0i64;
    let mut modifications_records: Vec<ServicingModificationRecord> = Vec::new();

    struct LiveRecalcContext {
        real_principal: i64,
        /// `(cursor_date, unpaid_interest, at_end_deferred_interest)` for DSI/MOB, `None` for AMORTIZED.
        interest_to: Option<(Ymd, i64, i64)>,
        /// Index into `bal_mods_as_of_snapshot` already included in `real_principal`.
        bal_mods_applied: usize,
        cur_set_aside: i64,
        /// Unpaid active dated fees as of `snapshot` that future AMORTIZED payments will pay before principal (#123).
        future_unpaid_dated_fees: i64,
        /// Unpaid opening interest as of `snapshot` that future AMORTIZED payments will pay before billed principal (#138).
        future_opening_int: i64,
        /// Unapplied interest credit as of `snapshot` that future AMORTIZED payments will shift from interest to principal (#138).
        future_int_credit: i64,
    }

    let opening_deferred_int_cell = std::cell::Cell::new(opening_deferred_int);
    // Shared tail-rebuilder (#82, #96, #98, #105, #107, #111, #114, #117): runs either as a read-only `trial`
    // (to solve for the exact level payment using only information known on `ev_date`) or commits the updated tail bills.
    #[allow(clippy::too_many_arguments)]
    let run_tail_bills = |ev_date: Ymd,
                          first_fut: usize,
                          known_len: usize,
                          recalc_bal: i64,
                          ledger: Option<(Ymd, i64, i64)>,
                          bal_mods_applied: usize,
                          cur_set_aside: i64,
                          base_pmt: i64,
                          scra_opt: Option<(i64, i64)>,
                          replaced_pmts: &[Ymd],
                          rates_known: &[(Ymd, i64)],
                          trial: bool,
                          b_list: &mut [ServicingBill],
                          bd_list: &[(Ymd, Ymd)],
                          dc_list: &mut [i64],
                          nb_list: &mut [i64],
                          ae_list: &mut [i64],
                          pa_list: &[u8],
                          io_flags: &[bool]|
     -> Result<(i64, i64), String> {
        if first_fut >= b_list.len() || (trial && first_fut >= known_len) {
            return Ok((0, recalc_bal));
        }
        let mut sim_bal = recalc_bal;
        let mut sim_sa = cur_set_aside;
        let mut cur_pmt = base_pmt;
        let (mut sim_prev_due, mut sim_deferred, first_idx) = match ledger {
            Some((d, owed, _)) => (
                d,
                owed,
                bd_list
                    .iter()
                    .position(|&(_, due)| due > d)
                    .unwrap_or(first_fut)
                    .min(first_fut),
            ),
            None if first_fut > 0 => (bd_list[first_fut - 1].1, dc_list[first_fut - 1], first_fut),
            None => (opening_charged_through.unwrap_or(schedule_start), opening_deferred_int_cell.get(), 0),
        };
        let last_idx = if trial { known_len - 1 } else { b_list.len() - 1 };
        let rates: &[(Ymd, i64)] = if trial { rates_known } else { &rate_overrides_m };
        let agreed = |period: u32| {
            !trial || skip_agreed_on.get(&period).is_none_or(|&d| d <= ev_date)
        };
        // Read waiting `AT_END` and `NEXT_BILL` interest strictly from the parallel carry vectors (#117)
        // to avoid double-counting across consecutive tail rebuilds!
        let mut sim_end: i64 = match ledger {
            Some((_, _, waiting)) => waiting,
            None if first_idx > 0 => ae_list.get(first_idx - 1).copied().unwrap_or(0),
            None => opening_at_end_int,
        };
        let mut sim_next: i64 = if first_idx > 0 {
            nb_list.get(first_idx - 1).copied().unwrap_or(0)
        } else {
            opening_next_bill_int
        };
        if let Some((d, _, _)) = ledger {
            sim_next = sim_next.min(sim_deferred.max(0));
            sim_deferred -= sim_next;
            let open: i64 = b_list
                .iter()
                .zip(bd_list.iter())
                .filter(|(_, &(_, due))| due <= d)
                .map(|(b, _)| b.remaining_due_cents)
                .sum();
            let to_int = open.min(sim_deferred.max(0));
            sim_deferred -= to_int;
            sim_bal = (sim_bal - (open - to_int)).max(0);
        }

        let mut bm_idx = bal_mods_applied;
        let bal_applied_cutoff = sim_prev_due;
        if !trial {
            while bm_idx < bal_mods_as_of_snapshot.len()
                && bal_mods_as_of_snapshot[bm_idx].0 <= sim_prev_due
            {
                let (_, amt) = bal_mods_as_of_snapshot[bm_idx];
                bm_idx += 1;
                sim_bal = checked_add_i64(sim_bal, amt, "recalcPreModBal")?.max(0);
            }
        }

        let mut last_bill_core = 0i64;
        let mut start_bal = recalc_bal;
        let mut start_bal_captured = false;
        for idx in first_idx..=last_idx {
            let due = bd_list[idx].1;
            let p_start = sim_prev_due;
            let anchor_d = pa_list.get(idx).copied().unwrap_or(effective_first_anchor);
            let anchor_d_opt = if use_anchor_for_conv { Some(anchor_d) } else { None };
            let period = b_list[idx].bill_no;
            let period_freq = period_freqs_cell
                .borrow()
                .get(idx)
                .copied()
                .unwrap_or(active_freq_cell.get());
            let period_ppy = period_freq.periods_per_year_u32();
            let is_skipped = skipped_set.borrow().contains(&period) && idx < last_idx && agreed(period);
            let is_io = io_flags.get(idx).copied().unwrap_or(false) && idx < last_idx;
            let paid_ahead = idx < first_fut || b_list[idx].total_paid_cents > 0;
            if idx >= first_fut && !start_bal_captured && (!paid_ahead || ledger.is_some()) {
                start_bal = sim_bal;
                start_bal_captured = true;
            }
            if paid_ahead && ledger.is_none() {
                // Already had cash applied or precedes `first_fut` in AMORTIZED/behind mode: keep intact.
                if !trial {
                    while bm_idx < bal_mods_as_of_snapshot.len()
                        && bal_mods_as_of_snapshot[bm_idx].0 <= due
                    {
                        let (_, amt) = bal_mods_as_of_snapshot[bm_idx];
                        bm_idx += 1;
                        sim_bal = checked_add_i64(sim_bal, amt, "recalcSkipModBal")?.max(0);
                    }
                }
                sim_bal = (sim_bal - b_list[idx].scheduled_principal_cents).max(0);
                sim_prev_due = due;
                continue;
            }

            // Collect balance modifications falling inside `(p_start, due)` on commit pass (#105 Cause 5, #145 Small #2).
            // A mod dated on `due` rolls into the next bill (except on the final bill).
            let opening_before_mod = sim_bal;
            let mut mod_delta = 0i64;
            let mut period_mods: Vec<(Ymd, i64)> = Vec::new();
            if !trial {
                while bm_idx < bal_mods_as_of_snapshot.len()
                    && (bal_mods_as_of_snapshot[bm_idx].0 < due
                        || (idx == last_idx && bal_mods_as_of_snapshot[bm_idx].0 == due))
                {
                    let (md, amt) = bal_mods_as_of_snapshot[bm_idx];
                    bm_idx += 1;
                    mod_delta = checked_add_i64(mod_delta, amt, "recalcBalMod")?;
                    period_mods.push((md, amt));
                }
            }
            // Exact-date principal moves (`SET_ASIDE`, `ADD_TO_PRINCIPAL`) already reflected in `opening_before_mod` (#114).
            let mut moved_in_period: Vec<(Ymd, i64)> = principal_moves
                .borrow()
                .iter()
                .copied()
                .filter(|&(d, _)| d > p_start && d < due)
                .collect();
            if input.billing_model == BillingModel::Amortized {
                // So are the advances and reductions applied before this rebuild.
                moved_in_period.extend(
                    bal_mods_as_of_snapshot[..bal_mods_applied]
                        .iter()
                        .copied()
                        .filter(|&(d, _)| d > p_start && d < due),
                );
                moved_in_period.sort_by_key(|&(d, _)| d);
            }

            let p_accrued = if (sim_bal <= 0 && mod_delta <= 0 && moved_in_period.is_empty()) || due <= p_start {
                0
            } else if input.billing_model == BillingModel::MonthlyOnBalance {
                let (has_mid_split, eff_mob_base, eff_mob_rates) = if trial {
                    if mob_period_by_days_sched {
                        let tr: Vec<(Ymd, i64)> = rates
                            .iter()
                            .copied()
                            .filter(|&(rd, _)| rd > p_start && rd < due)
                            .collect();
                        let base = rates
                            .iter()
                            .rev()
                            .find(|&&(rd, _)| rd <= p_start)
                            .map(|&(_, r)| r)
                            .unwrap_or(effective_base_rate_m);
                        (!tr.is_empty(), base, tr)
                    } else {
                        mob_period_rate_plan(
                            &rate_timeline,
                            rates,
                            effective_base_rate_m,
                            p_start,
                            due,
                            false,
                            Some(ev_date),
                        )
                    }
                } else {
                    mob_period_rate_plan(
                        &rate_timeline,
                        rates,
                        effective_base_rate_m,
                        p_start,
                        due,
                        mob_period_by_days_sched,
                        None,
                    )
                };
                let is_whole_std = period_freq.is_whole_period(
                    p_start,
                    due,
                    anchor_d,
                    sm_pair_cell.get(),
                );
                if !moved_in_period.is_empty() || (!period_mods.is_empty() && mob_extra_by_days_sched) {
                    let moved_sum: i64 = moved_in_period.iter().map(|m| m.1).sum();
                    let mut all_segs: Vec<(Ymd, i64)> = moved_in_period.clone();
                    if mob_extra_by_days_sched {
                        all_segs.extend(period_mods.iter().copied());
                        all_segs.sort_by_key(|&(d, _)| d);
                    }
                    let extra_mod_at_start: i64 = if !mob_extra_by_days_sched { mod_delta } else { 0 };
                    let mut seg_bal = (opening_before_mod - moved_sum + extra_mod_at_start).max(0);
                    let mut seg_cur = p_start;
                    let mut acc_tot = 0i64;
                    for (md, amt) in all_segs {
                        if md > seg_cur && seg_bal > 0 {
                            let (seg_i, _) = accrue_across_rates_exact(
                                seg_bal,
                                seg_cur,
                                md,
                                eff_mob_base,
                                &eff_mob_rates,
                                input.convention,
                                input.rounding_mode,
                                anchor_d_opt,
                                period_ppy,
                                None,
                                None,
                            )?;
                            acc_tot = checked_add_i64(acc_tot, seg_i, "recalcMobSegInt")?;
                            seg_cur = md;
                        }
                        seg_bal = checked_add_i64(seg_bal, amt, "recalcMobSegBal")?.max(0);
                    }
                    if due > seg_cur && seg_bal > 0 {
                        let (tail_i, _) = accrue_across_rates_exact(
                            seg_bal,
                            seg_cur,
                            due,
                            eff_mob_base,
                            &eff_mob_rates,
                            input.convention,
                            input.rounding_mode,
                            anchor_d_opt,
                            period_ppy,
                            None,
                            None,
                        )?;
                        acc_tot = checked_add_i64(acc_tot, tail_i, "recalcMobSegInt")?;
                    }
                    acc_tot
                } else {
                    let bal_at_due = checked_add_i64(opening_before_mod, mod_delta, "recalcMobBal")?.max(0);
                    if bal_at_due <= 0 {
                        0
                    } else if has_mid_split || (mob_period_by_days_sched && !is_whole_std) {
                        accrue_across_rates_exact(
                            bal_at_due,
                            p_start,
                            due,
                            eff_mob_base,
                            &eff_mob_rates,
                            input.convention,
                            input.rounding_mode,
                            anchor_d_opt,
                            period_ppy,
                            None,
                            None,
                        )?
                        .0
                    } else {
                        let num = (bal_at_due as i128)
                            .checked_mul(eff_mob_base as i128)
                            .ok_or_else(|| "Recalc MOB interest overflow".to_string())?;
                        let den = (period_ppy as i128) * 1_000_000i128;
                        i128_to_i64_checked(round_rational(num, den, input.rounding_mode), "recalcMobInt")?
                    }
                }
            } else if period_mods.is_empty() && moved_in_period.is_empty() {
                accrue_across_rates_exact(
                    sim_bal,
                    p_start,
                    due,
                    effective_base_rate_m,
                    rates,
                    input.convention,
                    input.rounding_mode,
                    anchor_d_opt,
                    period_ppy,
                    None,
                    None,
                )?
                .0
            } else {
                let moved_sum: i64 = moved_in_period.iter().map(|m| m.1).sum();
                let mut all_segs: Vec<(Ymd, i64)> = moved_in_period;
                all_segs.extend(period_mods.iter().copied());
                all_segs.sort_by_key(|&(d, _)| d);
                let mut seg_bal = (opening_before_mod - moved_sum).max(0);
                let mut seg_cur = p_start;
                let mut acc_tot = 0i64;
                for (md, amt) in all_segs {
                    if md > seg_cur && seg_bal > 0 {
                        let (seg_i, _) = accrue_across_rates_exact(
                            seg_bal,
                            seg_cur,
                            md,
                            effective_base_rate_m,
                            rates,
                            input.convention,
                            input.rounding_mode,
                            anchor_d_opt,
                            period_ppy,
                            None,
                            None,
                        )?;
                        acc_tot = checked_add_i64(acc_tot, seg_i, "recalcModSegInt")?;
                        seg_cur = md;
                    }
                    seg_bal = checked_add_i64(seg_bal, amt, "recalcModSegBal")?.max(0);
                }
                if due > seg_cur && seg_bal > 0 {
                    let (tail_i, _) = accrue_across_rates_exact(
                        seg_bal,
                        seg_cur,
                        due,
                        effective_base_rate_m,
                        rates,
                        input.convention,
                        input.rounding_mode,
                        anchor_d_opt,
                        period_ppy,
                        None,
                        None,
                    )?;
                    acc_tot = checked_add_i64(acc_tot, tail_i, "recalcModSegInt")?;
                }
                acc_tot
            };

            if mod_delta != 0 {
                sim_bal = checked_add_i64(opening_before_mod, mod_delta, "recalcOpeningBal")?.max(0);
                if !trial
                    && input.contract_payment_cents.is_none()
                    && idx < last_idx
                    && !is_skipped
                    && !is_io
                {
                    let rem_after_mod = ((idx..=last_idx)
                        .filter(|&k| !io_flags.get(k).copied().unwrap_or(false) || k == last_idx)
                        .count()) as u32;
                    let r_mod = rate_timeline.contract_rate_at(due).0;
                    if sim_bal > 0 && rem_after_mod > 0 {
                        cur_pmt = calc_pmt_equal(sim_bal, r_mod, rem_after_mod);
                    }
                }
            }

            if paid_ahead {
                // In PER_PAYMENT DSI, a bill with $0 remaining (paid early or cleared by RE_AGE)
                // triggers no payment on `due`, so accrual MUST stay unsplit across `due` (#98).
                if b_list[idx].remaining_due_cents == 0
                    && !is_skipped
                    && input.billing_model == BillingModel::DailySimpleInterest
                    && input.interest_rounding_rule == DsiInterestRoundingRule::PerPayment
                {
                    if mod_delta != 0 {
                        sim_bal = checked_add_i64(opening_before_mod, mod_delta, "recalcSkipPaidBal")?.max(0);
                    }
                    continue;
                }
                // In ledger mode, nothing (or only the remaining due) comes in on this date.
                if is_skipped {
                    if !trial {
                        if let Some(kept) = skipped_month_int.borrow_mut().get_mut(idx) {
                            *kept = p_accrued;
                        }
                    }
                    match skip_rule_of_pno(period) {
                        SkipInterestRule::Waived => {}
                        SkipInterestRule::AtEnd => {
                            sim_end = checked_add_i64(sim_end, p_accrued, "recalcAtEnd")?;
                        }
                        SkipInterestRule::NextBill => {
                            sim_next = checked_add_i64(sim_next, p_accrued, "recalcNextBill")?;
                        }
                        SkipInterestRule::NextPayments => {
                            sim_deferred = checked_add_i64(sim_deferred, p_accrued, "recalcDeferred")?;
                        }
                    }
                } else {
                    sim_deferred = checked_add_i64(sim_deferred, p_accrued, "recalcDeferred")?;
                }
                let left = b_list[idx].remaining_due_cents;
                let to_int = left.min(sim_deferred.max(0));
                sim_deferred -= to_int;
                sim_bal = (sim_bal - (left - to_int)).max(0);
                sim_prev_due = sim_prev_due.max(due);
                continue;
            }

            let mut dated_pmt_ov: Option<i64> = None;
            for (_, c_eff, fd, ld, p_cents) in &dated_payment_changes {
                if due >= *c_eff
                    && due >= *fd
                    && ld.is_none_or(|l| due <= l)
                    && (!trial || *c_eff <= ev_date)
                    && (ld.is_some() || !replaced_pmts.iter().any(|&d| *c_eff < d))
                {
                    dated_pmt_ov = Some(*p_cents);
                }
            }

            let mut on_top = 0i64;
            let mut sa_on_last = 0i64;
            let (si, sp, p_ib_used) = if is_skipped {
                if !trial {
                    if let Some(kept) = skipped_month_int.borrow_mut().get_mut(idx) {
                        *kept = p_accrued;
                    }
                }
                match skip_rule_of_pno(period) {
                    SkipInterestRule::Waived => {}
                    SkipInterestRule::AtEnd => {
                        sim_end = checked_add_i64(sim_end, p_accrued, "recalcAtEnd")?;
                    }
                    SkipInterestRule::NextBill => {
                        sim_next = checked_add_i64(sim_next, p_accrued, "recalcNextBill")?;
                    }
                    SkipInterestRule::NextPayments => {
                        sim_deferred = checked_add_i64(sim_deferred, p_accrued, "recalcDeferred")?;
                    }
                }
                (0, 0, 0)
            } else {
                on_top = std::mem::take(&mut sim_next);
                if idx == last_idx {
                    on_top = checked_add_i64(on_top, std::mem::take(&mut sim_end), "recalcSchedInt")?;
                }
                let tot_i = checked_add_i64(
                    checked_add_i64(p_accrued, sim_deferred, "recalcSchedInt")?.max(0),
                    on_top,
                    "recalcSchedInt",
                )?;
                if idx == last_idx {
                    sim_deferred = 0;
                    sa_on_last = sim_sa;
                    let total_p = checked_add_i64(sim_bal, sim_sa, "recalcFinalPrin")?;
                    let ib_used = sim_bal;
                    sim_sa = 0;
                    (tot_i, total_p, ib_used)
                } else if is_io {
                    sim_deferred = 0;
                    (tot_i, 0, 0)
                } else {
                    let target_base = if let Some(ov_p) =
                        dated_pmt_ov.or_else(|| pay_override_map.get(&period).copied())
                    {
                        ov_p
                    } else if let Some((old_rate_m, new_rate_m)) = scra_opt {
                        let old_i = if sim_bal > 0 {
                            try_interest_cents_exact(
                                sim_bal,
                                old_rate_m,
                                p_start,
                                due,
                                input.convention,
                                input.rounding_mode,
                                anchor_d_opt,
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
                                anchor_d_opt,
                                ppy_u32,
                            )?
                        } else {
                            0
                        };
                        let saved = (old_i - new_i).max(0);
                        (cur_pmt - saved).max(0)
                    } else {
                        cur_pmt
                    };
                    let target = checked_add_i64(target_base, on_top, "recalcTargetPayment")?;
                    let ib = tot_i.min(target);
                    sim_deferred = tot_i - ib;
                    let max_non_balloon = (sim_bal - balloon_cents).max(0);
                    let p_ib = (target - ib).min(max_non_balloon);
                    let p_sa = if sim_bal - p_ib == 0 && balloon_cents == 0 && sim_sa > 0 {
                        (target - ib - p_ib).max(0).min(sim_sa)
                    } else {
                        0
                    };
                    sim_sa -= p_sa;
                    // The bill that pays the last of the principal also takes waiting `AT_END` interest, up to the payment (#128).
                    let ib_end = if sim_bal == p_ib && balloon_cents == 0 && sim_sa == 0 {
                        (target - ib - p_ib - p_sa).max(0).min(sim_end)
                    } else {
                        0
                    };
                    sim_end -= ib_end;
                    (
                        checked_add_i64(ib, ib_end, "recalcIntPlusEnd")?,
                        checked_add_i64(p_ib, p_sa, "recalcPrinPlusSa")?,
                        p_ib,
                    )
                }
            };
            let closing = (sim_bal - p_ib_used).max(0);
            let inst_due = checked_add_i64(si, sp, "recalcTotalDue")?;
            if !trial {
                let td = if input.fees_count_toward_delinquency {
                    checked_add_i64(inst_due, b_list[idx].scheduled_fees_cents, "recalcTotalDue")?
                } else {
                    inst_due
                };
                let eff_r = rate_timeline.effective_rate_at(p_start);
                b_list[idx].annual_rate_bps = (eff_r + 50) / 100;
                b_list[idx].annual_rate_pct = (eff_r as f64) / 10_000.0;
                b_list[idx].opening_balance_cents = opening_before_mod;
                if mod_delta != 0 || due > bal_applied_cutoff {
                    b_list[idx].balance_mod_cents = mod_delta;
                }
                b_list[idx].scheduled_interest_cents = si;
                b_list[idx].scheduled_principal_cents = sp;
                b_list[idx].total_due_cents = td;
                b_list[idx].remaining_due_cents = td;
                b_list[idx].closing_balance_cents = closing;
                dc_list[idx] = sim_deferred;
                nb_list[idx] = sim_next;
                ae_list[idx] = sim_end;
            }
            sim_bal = closing;
            sim_prev_due = due;
            last_bill_core = inst_due - on_top - sa_on_last;
        }
        Ok((last_bill_core - balloon_cents, start_bal))
    };

    let mut live_recalc_idx = 0usize;
    let mut live_recalc_occurred = false;
    #[allow(clippy::too_many_arguments)]
    let apply_live_recalc_up_to = |cutoff: Ymd,
                                   strict_before: bool,
                                   lr_idx: &mut usize,
                                   did_recalc: &mut bool,
                                   cur_reg_pmt: &mut i64,
                                   ctx: LiveRecalcContext,
                                   b_list: &mut [ServicingBill],
                                   bd_list: &[(Ymd, Ymd)],
                                   dc_list: &mut [i64],
                                   nb_list: &mut [i64],
                                   ae_list: &mut [i64],
                                   pa_list: &[u8],
                                   io_flags: &[bool]|
     -> Result<(), String> {
        while *lr_idx < live_recalc_batches.len()
            && (if strict_before {
                live_recalc_batches[*lr_idx].ev_date < cutoff
            } else {
                live_recalc_batches[*lr_idx].ev_date <= cutoff
            })
        {
            let batch = live_recalc_batches[*lr_idx].clone();
            *lr_idx += 1;
            let ev_date = batch.ev_date;
            principal_moves.borrow_mut().append(&mut amort_paid_ahead.borrow_mut());
            principal_moves.borrow_mut().append(&mut amort_refund_moves.borrow_mut());
            // First future bill: honor optional explicit `firstDueDate` (#98), else strictly after `ev_date`!
            let first_fut_opt = if let Some(fd) = batch.first_due_override {
                bd_list.iter().position(|&(_, d)| d >= fd)
            } else {
                bd_list.iter().position(|&(_, d)| d > ev_date)
            };
            let Some(first_fut) = first_fut_opt else {
                continue;
            };
            // Up to date (or non-recalc / ADD_TO_PRINCIPAL rebuild, #114): start from real ledger principal,
            // cursor, and unpaid/at-end interest (#105). Behind (or AMORTIZED): start from schedule balance
            // with principal already paid on later bills added back.
            let from_ledger = !batch.recalc_payment
                || add_to_principal_events.iter().any(|e| e.eff == ev_date);
            let ledger = ctx.interest_to.filter(|&(to, _, _)| {
                from_ledger
                    || !b_list.iter().zip(bd_list.iter()).any(|(b, &(_, d))| {
                        (d < ev_date || (d > ev_date && d <= to)) && b.remaining_due_cents > 0
                    })
            });
            // Unpaid principal already billed on due bills (`d <= ev_date`) must NOT be double-counted (#68, #98)!
            // Simulate bill-level allocation in the loan's waterfall order so fees ahead of principal reduce `rem_p`
            // while fees behind principal (e.g. `["PRINCIPAL", "INTEREST", "FEES"]`) do not (#138), and carry forward
            // future unpaid dated fees (#123), opening interest, and unapplied interest credits (#138) in AMORTIZED.
            let lr_buckets: Vec<&str> = if input.allocation_strategy == AllocationStrategy::CustomOrder
                && !input.custom_waterfall.is_empty()
            {
                input.custom_waterfall.iter().map(|s| s.as_str()).collect()
            } else {
                vec!["FEES", "INTEREST", "PRINCIPAL"]
            };
            let mut fee_left = if ledger.is_none() && ev_date >= snapshot {
                ctx.future_unpaid_dated_fees
            } else {
                0
            };
            let mut open_int_left =
                if ledger.is_none() && ev_date >= snapshot && lr_buckets.contains(&"INTEREST") {
                    ctx.future_opening_int
                } else {
                    0
                };
            let mut int_credit_left = if ledger.is_none() && ev_date >= snapshot {
                ctx.future_int_credit
            } else {
                0
            };
            let mut unpaid_due_billed_prin = 0i64;
            for (i, b) in b_list.iter().enumerate() {
                if bd_list[i].1 <= ev_date && b.remaining_due_cents > 0 {
                    let mut rem = b.remaining_due_cents;
                    let pf_dated = rem.min(fee_left);
                    rem -= pf_dated;
                    fee_left -= pf_dated;
                    let pi_open = rem.min(open_int_left);
                    rem -= pi_open;
                    open_int_left -= pi_open;
                    let mut f_rem = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                    let mut i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                    let mut p_rem = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                    if int_credit_left > 0 {
                        let cr = int_credit_left.min(i_rem);
                        i_rem -= cr;
                        p_rem = checked_add_i64(p_rem, cr, "recalcIntCreditPrin")?;
                        int_credit_left -= cr;
                    }
                    let mut p_paid = 0i64;
                    for &bucket in &lr_buckets {
                        match bucket {
                            "FEES" => {
                                let pay = rem.min(f_rem);
                                rem -= pay;
                                f_rem -= pay;
                            }
                            "INTEREST" => {
                                let pay = rem.min(i_rem);
                                rem -= pay;
                                i_rem -= pay;
                            }
                            "PRINCIPAL" => {
                                let pay = rem.min(p_rem);
                                rem -= pay;
                                p_rem -= pay;
                                p_paid += pay;
                            }
                            _ => {}
                        }
                    }
                    unpaid_due_billed_prin =
                        checked_add_i64(unpaid_due_billed_prin, p_paid, "unpaidDueBilledPrin")?;
                }
            }
            let paid_ahead_prin: i64 = b_list
                .iter()
                .zip(bd_list.iter())
                .filter(|(_, &(_, d))| d > ev_date)
                .map(|(b, _)| b.paid_principal_cents)
                .sum();
            // The bills between `ev_date` and a later `firstDueDate` (#98, #125) are paid first: take their principal off.
            let billed_before_first: i64 = b_list
                .iter()
                .zip(bd_list.iter())
                .take(first_fut)
                .filter(|(_, &(_, d))| d > ev_date)
                .map(|(b, _)| b.scheduled_principal_cents)
                .sum();
            let recalc_bal = if ledger.is_some() {
                ctx.real_principal.max(0)
            } else {
                (ctx.real_principal - unpaid_due_billed_prin + paid_ahead_prin - billed_before_first).max(0)
            };
            // Use only bills/skips/rates known on `ev_date` during the trial solve (#105, #111).
            let added_after = added_on.borrow().iter().filter(|&&d| d > ev_date).count();
            let known_len = b_list.len().saturating_sub(added_after);
            let full_indices: Vec<usize> = (first_fut..known_len)
                .filter(|&i| {
                    let b = &b_list[i];
                    let last = i + 1 == known_len;
                    b.total_paid_cents == 0
                        && (last || !io_flags.get(i).copied().unwrap_or(false))
                        && (last
                            || !skipped_set.borrow().contains(&b.bill_no)
                            || skip_agreed_on.get(&b.bill_no).is_some_and(|&d| d > ev_date))
                })
                .collect();
            let rem_terms = full_indices.len() as u32;
            let rate_now_contract = rate_timeline.contract_rate_at(ev_date).0;
            let rate_now_eff = rate_timeline.effective_rate_at(ev_date);
            let mut rates_known: Vec<(Ymd, i64)> = rate_overrides_m
                .iter()
                .copied()
                .filter(|&(d, _)| d < ev_date)
                .collect();
            rates_known.push((ev_date, rate_now_eff));

            // Earlier open-ended PAYMENT changes end when a later RECALCULATE sets a new payment (#111).
            let replaced_pmts: Vec<Ymd> = live_recalc_batches[..*lr_idx]
                .iter()
                .filter(|b| b.recalc_payment)
                .map(|b| b.ev_date)
                .collect();
            // Preserve an active SCRA reduction across subsequent non-recalc tail rebuilds (#112/#114).
            let reduction = live_recalc_batches[..*lr_idx]
                .iter()
                .rev()
                .find(|b| b.recalc_payment || b.scra_reduction.is_some())
                .and_then(|b| b.scra_reduction);

            if batch.recalc_payment && rem_terms > 0 {
                let start_bal = run_tail_bills(
                    ev_date,
                    first_fut,
                    known_len,
                    recalc_bal,
                    ledger,
                    ctx.bal_mods_applied,
                    ctx.cur_set_aside,
                    0,
                    None,
                    &replaced_pmts,
                    &rates_known,
                    true,
                    b_list,
                    bd_list,
                    dc_list,
                    nb_list,
                    ae_list,
                    pa_list,
                    io_flags,
                )?
                .1;
                let formula = calc_pmt_equal(start_bal, rate_now_contract, rem_terms);
                let mut new_pmt = formula;
                if rem_terms > 1 && start_bal > 0 && !rate_timeline.is_suspended_at(ev_date) {
                    let mut gap = |p: i64| -> Result<i64, String> {
                        Ok(run_tail_bills(
                            ev_date,
                            first_fut,
                            known_len,
                            recalc_bal,
                            ledger,
                            ctx.bal_mods_applied,
                            ctx.cur_set_aside,
                            p,
                            None,
                            &replaced_pmts,
                            &rates_known,
                            true,
                            b_list,
                            bd_list,
                            dc_list,
                            nb_list,
                            ae_list,
                            pa_list,
                            io_flags,
                        )?
                        .0
                            - p)
                    };
                    if gap(formula)?.abs() > rem_terms as i64 {
                        let mut lo = 0i64;
                        let mut hi = start_bal.max(1).saturating_mul(2).min(MAX_MONETARY_CENTS);
                        while hi < MAX_MONETARY_CENTS && gap(hi)? > 0 {
                            hi = hi.saturating_mul(2).min(MAX_MONETARY_CENTS);
                        }
                        while hi - lo > 1 {
                            let mid = lo + (hi - lo) / 2;
                            if gap(mid)? > 0 {
                                lo = mid;
                            } else {
                                hi = mid;
                            }
                        }
                        new_pmt = if gap(lo)?.abs() < gap(hi)?.abs() { lo } else { hi };
                    }
                }
                *cur_reg_pmt = new_pmt;
            }
            let base_for_commit = *cur_reg_pmt;
            run_tail_bills(
                ev_date,
                first_fut,
                b_list.len(),
                recalc_bal,
                ledger,
                ctx.bal_mods_applied,
                ctx.cur_set_aside,
                base_for_commit,
                reduction,
                &replaced_pmts,
                &rates_known,
                false,
                b_list,
                bd_list,
                dc_list,
                nb_list,
                ae_list,
                pa_list,
                io_flags,
            )?;
            *did_recalc = true;
        }
        Ok(())
    };

    // Helper for chronological RE_AGE (#51, #85, #86, #98, #102): clear past-due status on missed bills due <= re_date,
    // emit warning if nothing was missed (#102), and when move_missed_to_end == true, append `moved_count` new due dates
    // (failing closed past 40-year limit #86!) so the same-day tail rebuild puts the remainder ONLY on the new final bill!
    let mut re_age_idx = 0usize;
    let apply_re_age_up_to = |cutoff: Ymd,
                              r_idx: &mut usize,
                              b_list: &mut Vec<ServicingBill>,
                              bd_list: &mut Vec<(Ymd, Ymd)>,
                              dc_list: &mut Vec<i64>,
                              nb_list: &mut Vec<i64>,
                              ae_list: &mut Vec<i64>,
                              pa_list: &mut Vec<u8>,
                              io_flags: &mut Vec<bool>,
                              warn_list: &mut Vec<ServicingWarning>,
                              post_anc: u8,
                              sm_pair: [u8; 2]|
     -> Result<(), String> {
        while *r_idx < re_age_events.len() && re_age_events[*r_idx].0 <= cutoff {
            let (re_date, re_id, move_to_end) = re_age_events[*r_idx].clone();
            *r_idx += 1;
            let mut moved_count = 0usize;
            let mut moved_int = 0i64;
            for (b, &(_, due_y)) in b_list.iter_mut().zip(bd_list.iter()) {
                if due_y <= re_date && b.remaining_due_cents > 0 {
                    if move_to_end {
                        let missed = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                        moved_int = checked_add_i64(moved_int, missed, "reAgedInterest")?;
                        b.scheduled_interest_cents = b.paid_interest_cents;
                        b.scheduled_principal_cents = b.paid_principal_cents;
                        b.total_due_cents = b.total_paid_cents;
                    }
                    b.remaining_due_cents = 0;
                    b.days_past_due = 0;
                    b.status = "PAID".into();
                    io_closed.borrow_mut().insert(b.bill_no);
                    moved_count += 1;
                }
            }
            // `AMORTIZED` keeps unpaid interest only in its bills, so the interest moved now waits for the last bill (#132).
            if input.billing_model == BillingModel::Amortized && moved_int > 0 {
                let from = bd_list.iter().rposition(|&(_, due_y)| due_y <= re_date).unwrap_or(0);
                for waiting in ae_list.iter_mut().skip(from) {
                    *waiting = checked_add_i64(*waiting, moved_int, "reAgedInterest")?;
                }
            }
            if moved_count == 0 {
                warn_list.push(ServicingWarning {
                    code: "RE_AGE_NOTHING_MISSED".into(),
                    id: Some(re_id.clone()),
                    date: Some(re_date.to_iso()),
                    message: format!(
                        "RE_AGE '{}' on {} found no past-due bills to clear.",
                        re_id, re_date
                    ),
                });
                continue;
            }
            if move_to_end {
                let new_total = b_list
                    .len()
                    .checked_add(moved_count)
                    .ok_or_else(|| "RE_AGE bill count overflow".to_string())?;
                if new_total > max_payments as usize {
                    return Err(format!(
                        "RE_AGE '{}' moving {} missed payments would reach {} payments, exceeding the {} payment limit for {:?}",
                        re_id, moved_count, new_total, max_payments, input.payment_frequency
                    ));
                }
                for _ in 0..moved_count {
                    let last_due = bd_list.last().map(|&(_, d)| d).unwrap_or(re_date);
                    let last_anc = pa_list.last().copied().unwrap_or(post_anc);
                    let last_freq = period_freqs_cell.borrow().last().copied().unwrap_or(active_freq_cell.get());
                    let next_d = next_due_date_after(
                        last_due,
                        last_freq,
                        last_anc,
                        sm_pair,
                    );
                    let open_d = if input.pre_bill_days > 0 {
                        let sh = next_d.add_days(-(input.pre_bill_days as i64));
                        if sh < last_due { last_due } else { sh }
                    } else {
                        next_d
                    };
                    let new_no = (b_list.len() + 1) as u32;
                    let last_rate_m = rate_timeline.effective_rate_at(last_due);
                    let prev_dc = dc_list.last().copied().unwrap_or(0);
                    let prev_nb = nb_list.last().copied().unwrap_or(0);
                    let prev_ae = ae_list.last().copied().unwrap_or(0);
                    bd_list.push((open_d, next_d));
                    dc_list.push(prev_dc);
                    nb_list.push(prev_nb);
                    ae_list.push(prev_ae);
                    pa_list.push(last_anc);
                    io_flags.push(false);
                    added_on.borrow_mut().push(re_date);
                    skipped_month_int.borrow_mut().push(0);
                    period_freqs_cell.borrow_mut().push(last_freq);
                    b_list.push(ServicingBill {
                        bill_no: new_no,
                        period_start: last_due.to_iso(),
                        open_date: open_d.to_iso(),
                        due_date: next_d.to_iso(),
                        annual_rate_bps: (last_rate_m + 50) / 100,
                        annual_rate_pct: (last_rate_m as f64) / 10_000.0,
                        opening_balance_cents: 0,
                        balance_mod_cents: 0,
                        scheduled_interest_cents: 0,
                        scheduled_fees_cents: 0,
                        scheduled_principal_cents: 0,
                        total_due_cents: 0,
                        paid_interest_cents: 0,
                        paid_fees_cents: 0,
                        paid_principal_cents: 0,
                        total_paid_cents: 0,
                        remaining_due_cents: 0,
                        closing_balance_cents: 0,
                        status: "UPCOMING".into(),
                        days_past_due: 0,
                        split_payment: false,
                        payments: Vec::new(),
                        change_ids: vec![re_id.clone()],
                        late_fee_credit_cents: 0,
                    });
                }
            }
        }
        Ok(())
    };

    // Helper for MODIFY change (#99): rebuilds the schedule from `firstDueDate` onward with one agreement!
    let mut modify_idx = 0usize;
    #[allow(clippy::too_many_arguments)]
    let apply_modify_up_to = |cutoff: Ymd,
                              strict_before: bool,
                              m_idx: &mut usize,
                              prin: &mut i64,
                              unpaid_int: &mut i64,
                              at_end_int_opt: Option<&mut i64>,
                              open_def_opt: Option<&mut i64>,
                              sa_cents: &mut i64,
                              tot_forg: &mut i64,
                              tot_cap_prin: &mut i64,
                              tot_sa_from_prin: &mut i64,
                              tot_sa_from_int: &mut i64,
                              cur_reg_pmt: &mut i64,
                              b_list: &mut Vec<ServicingBill>,
                              bd_list: &mut Vec<(Ymd, Ymd)>,
                              dc_list: &mut Vec<i64>,
                              nb_list: &mut Vec<i64>,
                              ae_list: &mut Vec<i64>,
                              pa_list: &mut Vec<u8>,
                              io_flags: &mut Vec<bool>,
                              mod_recs: &mut Vec<ServicingModificationRecord>,
                              post_anc: &mut u8,
                              sm_pair: &mut [u8; 2]|
     -> Result<bool, String> {
        let mut applied_any = false;
        let mut at_end_ref = at_end_int_opt;
        let mut open_def_ref = open_def_opt;
        while *m_idx < modify_events.len()
            && (if strict_before {
                modify_events[*m_idx].eff < cutoff
            } else {
                modify_events[*m_idx].eff <= cutoff
            })
        {
            let mv = modify_events[*m_idx].clone();
            *m_idx += 1;
            applied_any = true;
            let clear = mv.past_due_bills == ModifyPastDueBillsRule::Clear;
            let is_open = |b: &ServicingBill, due: Ymd| due <= mv.eff && b.remaining_due_cents > 0;

            // Roll any waiting `AT_END`/`NEXT_BILL`/`NEXT_PAYMENTS` skip interest into `*unpaid_int`
            // before modifying so it is never lost across a modification (#112, #117).
            let keep_len = bd_list.iter().take_while(|&&(_, d)| d <= mv.eff).count();
            if input.billing_model == BillingModel::Amortized {
                let (w_np, w_nb, w_ae) = if keep_len > 0 {
                    (
                        dc_list.get(keep_len - 1).copied().unwrap_or(0),
                        nb_list.get(keep_len - 1).copied().unwrap_or(0),
                        ae_list.get(keep_len - 1).copied().unwrap_or(0),
                    )
                } else {
                    (
                        open_def_ref.as_deref().copied().unwrap_or(0),
                        opening_next_bill_int,
                        opening_at_end_int,
                    )
                };
                if keep_len == 0 {
                    if let Some(od) = open_def_ref.as_deref_mut() {
                        *od = 0;
                    }
                }
                let waiting_sum = checked_add_i64(
                    checked_add_i64(w_np, w_nb, "modifyWaitingInt")?,
                    w_ae,
                    "modifyWaitingInt",
                )?;
                if waiting_sum > 0 {
                    *unpaid_int = checked_add_i64(*unpaid_int, waiting_sum, "modifyWaitingInt")?;
                }
                // AMORTIZED keeps unpaid billed interest inside past-due bills: pull it out when clearing (#112).
                if clear {
                    for (b, &(_, d)) in b_list.iter().zip(bd_list.iter()) {
                        if is_open(b, d) {
                            let billed = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                            *unpaid_int = checked_add_i64(*unpaid_int, billed, "modifyBilledInterest")?;
                        }
                    }
                }
            } else if let Some(ae) = at_end_ref.as_deref_mut() {
                if *ae > 0 {
                    *unpaid_int = checked_add_i64(*unpaid_int, *ae, "modifyWaitingAtEnd")?;
                    *ae = 0;
                }
            }

            // 1. Handle unpaid interest rule (KEEP / ADD_TO_PRINCIPAL / FORGIVE)
            match mv.unpaid_interest {
                ModifyUnpaidInterestRule::Keep => {}
                ModifyUnpaidInterestRule::AddToPrincipal => {
                    let cap_i = (*unpaid_int).max(0);
                    if cap_i > 0 {
                        *prin = checked_add_i64(*prin, cap_i, "modifyCapitalizedPrincipal")?;
                        *tot_cap_prin = checked_add_i64(*tot_cap_prin, cap_i, "totalCapitalizedPrincipal")?;
                        *unpaid_int -= cap_i;
                    }
                }
                ModifyUnpaidInterestRule::Forgive => {
                    let forg_i = (*unpaid_int).max(0);
                    if forg_i > 0 {
                        *tot_forg = checked_add_i64(*tot_forg, forg_i, "modifyForgivenInterest")?;
                        *unpaid_int -= forg_i;
                    }
                }
            }

            // 2. Handle set-aside principal (#96 + #99)
            if mv.set_aside_cents > 0 {
                let sa_p = mv.set_aside_cents.min(*prin);
                *prin -= sa_p;
                *sa_cents = checked_add_i64(*sa_cents, sa_p, "modifySetAside")?;
                *tot_sa_from_prin = checked_add_i64(*tot_sa_from_prin, sa_p, "totalSetAsideFromPrin")?;
                let rem_sa = mv.set_aside_cents - sa_p;
                if rem_sa > 0 && *unpaid_int > 0 {
                    let sa_i = rem_sa.min(*unpaid_int);
                    *unpaid_int -= sa_i;
                    *sa_cents = checked_add_i64(*sa_cents, sa_i, "modifySetAside")?;
                    *tot_sa_from_int = checked_add_i64(*tot_sa_from_int, sa_i, "totalSetAsideFromInt")?;
                }
            }

            // 3. Handle past-due bills (CLEAR vs KEEP, #112)
            let (mut open_int, mut open_prin) = (0i64, 0i64);
            for (b, &(_, d)) in b_list.iter().zip(bd_list.iter()) {
                if !clear && is_open(b, d) {
                    open_int += (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                    open_prin += (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                }
            }
            if input.billing_model != BillingModel::Amortized {
                let open = open_int + open_prin;
                open_int = open.min((*unpaid_int).max(0));
                open_prin = open - open_int;
            } else {
                open_int = 0;
            }
            if clear {
                for (b, &(_, due_y)) in b_list.iter_mut().zip(bd_list.iter()) {
                    if due_y <= mv.eff && b.remaining_due_cents > 0 {
                        b.scheduled_interest_cents = b.paid_interest_cents;
                        b.scheduled_principal_cents = b.paid_principal_cents;
                        b.total_due_cents = b.total_paid_cents;
                        b.remaining_due_cents = 0;
                        b.days_past_due = 0;
                        b.status = "PAID".into();
                        io_closed.borrow_mut().insert(b.bill_no);
                    }
                }
            }

            // 4. Truncate all future bills strictly after `mv.eff` and replace starting at `mv.first_due`
            b_list.truncate(keep_len);
            bd_list.truncate(keep_len);
            dc_list.truncate(keep_len);
            nb_list.truncate(keep_len);
            ae_list.truncate(keep_len);
            pa_list.truncate(keep_len);
            io_flags.truncate(keep_len);
            skipped_month_int.borrow_mut().truncate(keep_len);
            period_freqs_cell.borrow_mut().truncate(keep_len);
            io_end.set(io_end.get().min(keep_len));
            io_taken_off.borrow_mut().retain(|&no, _| no as usize <= keep_len);
            skipped_set.borrow_mut().retain(|&no| no as usize <= keep_len);
            if keep_len > 0 {
                dc_list[keep_len - 1] = 0;
                nb_list[keep_len - 1] = 0;
                ae_list[keep_len - 1] = 0;
            }

            let mod_freq = active_freq_cell.get();
            let mod_anchor = mv.first_due.day;
            *post_anc = mod_anchor;
            if mod_freq == PaymentFrequency::SemiMonthly {
                *sm_pair = PaymentFrequency::default_semi_monthly_pair(mod_anchor);
            }
            let mod_anchor_opt = if use_anchor_for_conv { Some(mod_anchor) } else { None };
            let mod_rate_m = mv
                .annual_rate_m
                .unwrap_or_else(|| rate_timeline.contract_rate_at(mv.eff).0);

            // What stays due in bills left open is excluded from the new modified terms (#112).
            let mod_prin = (*prin - open_prin).max(0);
            let mod_open_int = (*unpaid_int - open_int).max(0);
            let mod_sa = *sa_cents;
            // In AMORTIZED, `mod_open_int` is now embedded into the new bills' `scheduled_interest_cents`,
            // so move it out of `amort_opening_int_remaining` onto `dc_list[keep_len - 1]` (prevents double-count!).
            if input.billing_model == BillingModel::Amortized && mod_open_int > 0 {
                *unpaid_int = (*unpaid_int - mod_open_int).max(0);
                if let Some(last_dc) = dc_list.last_mut() {
                    *last_dc = checked_add_i64(*last_dc, mod_open_int, "modifyKeptDeferredInt")?;
                } else if let Some(od) = open_def_ref.as_deref_mut() {
                    *od = checked_add_i64(*od, mod_open_int, "modifyKeptDeferredInt")?;
                }
            }

            // Helper to simulate a candidate payment over a list of due dates starting from `mv.eff`
            let sim_modify = |due_list: &[Ymd], pmt_c: i64| -> Result<(i64, i64), String> {
                let mut sb = mod_prin;
                let mut si_rem = mod_open_int;
                let mut s_sa = mod_sa;
                let mut prev = mv.eff;
                let mut tot_int = mod_open_int;
                let mut last_pmt = 0i64;
                for (i, &due_d) in due_list.iter().enumerate() {
                    let p_int = if sb <= 0 {
                        0
                    } else if input.billing_model == BillingModel::MonthlyOnBalance {
                        let num = (sb as i128) * (mod_rate_m as i128);
                        let den = (ppy_u32 as i128) * 1_000_000i128;
                        i128_to_i64_checked(round_rational(num, den, input.rounding_mode), "modMobInt")?
                    } else {
                        try_interest_cents_exact(
                            sb,
                            mod_rate_m,
                            prev,
                            due_d,
                            input.convention,
                            input.rounding_mode,
                            mod_anchor_opt,
                            ppy_u32,
                        )?
                    };
                    tot_int = checked_add_i64(tot_int, p_int, "modTotInt")?;
                    si_rem = checked_add_i64(si_rem, p_int, "modIntRem")?;
                    let need = checked_add_i64(checked_add_i64(sb, s_sa, "modNeed")?, si_rem, "modNeed")?;
                    if i + 1 == due_list.len() || pmt_c >= need {
                        last_pmt = need;
                        break;
                    }
                    let pi = pmt_c.min(si_rem);
                    si_rem -= pi;
                    let rem1 = pmt_c - pi;
                    let pp = rem1.min(sb);
                    sb -= pp;
                    let rem2 = rem1 - pp;
                    let psa = rem2.min(s_sa);
                    s_sa -= psa;
                    last_pmt = pmt_c;
                    prev = due_d;
                }
                Ok((last_pmt, tot_int))
            };

            let build_n_dates = |n: u32| -> Vec<Ymd> {
                let mut out = Vec::with_capacity(n as usize);
                if n == 0 {
                    return out;
                }
                out.push(mv.first_due);
                for k in 1..n {
                    let prev_d = *out.last().unwrap();
                    let next_d = if mod_freq == PaymentFrequency::Monthly {
                        mv.first_due.add_months(k as i32, Some(mod_anchor))
                    } else {
                        next_due_date_after(prev_d, mod_freq, mod_anchor, *sm_pair)
                    };
                    out.push(next_d);
                }
                out
            };

            let (new_due_dates, solved_pmt) = match (mv.payments, mv.payment_cents) {
                (Some(n), Some(p)) => {
                    if keep_len + (n as usize) > max_payments as usize {
                        return Err(format!(
                            "MODIFY '{}' total payments {} exceed {} limit",
                            mv.id,
                            keep_len + n as usize,
                            max_payments
                        ));
                    }
                    (build_n_dates(n), p)
                }
                (Some(n), None) => {
                    if keep_len + (n as usize) > max_payments as usize {
                        return Err(format!(
                            "MODIFY '{}' total payments {} exceed {} limit",
                            mv.id,
                            keep_len + n as usize,
                            max_payments
                        ));
                    }
                    let dts = build_n_dates(n);
                    // Binary search for the exact payment that makes the last bill (excluding `mod_sa`)
                    // equal to the regular payments (#112).
                    let best_p = if mod_prin == 0 && mod_open_int == 0 {
                        0
                    } else {
                        let gap = |p: i64| -> Result<i64, String> {
                            Ok(sim_modify(&dts, p)?.0 - mod_sa - p)
                        };
                        let mut lo = 0i64;
                        let mut hi = (mod_prin + mod_open_int).max(1).saturating_mul(2).min(MAX_MONETARY_CENTS);
                        while hi < MAX_MONETARY_CENTS && gap(hi)? > 0 {
                            hi = hi.saturating_mul(2).min(MAX_MONETARY_CENTS);
                        }
                        while hi - lo > 1 {
                            let mid = lo + (hi - lo) / 2;
                            if gap(mid)? > 0 {
                                lo = mid;
                            } else {
                                hi = mid;
                            }
                        }
                        if gap(lo)?.abs() < gap(hi)?.abs() { lo } else { hi }.max(1)
                    };
                    (dts, best_p)
                }
                (None, Some(p)) => {
                    // Solve number of payments needed at fixed payment `p`
                    let max_rem = (max_payments as usize).saturating_sub(keep_len);
                    let mut dts: Vec<Ymd> = Vec::new();
                    let mut sb = mod_prin;
                    let mut si_rem = mod_open_int;
                    let mut s_sa = mod_sa;
                    let mut prev = mv.eff;
                    let mut k = 0u32;
                    while sb > 0 || si_rem > 0 || s_sa > 0 {
                        if dts.len() >= max_rem {
                            return Err(format!(
                                "MODIFY '{}' paymentCents {} does not amortize balance within {} payment limit",
                                mv.id, p, max_payments
                            ));
                        }
                        let due_d = if k == 0 {
                            mv.first_due
                        } else if input.payment_frequency == PaymentFrequency::Monthly {
                            mv.first_due.add_months(k as i32, Some(mod_anchor))
                        } else {
                            next_due_date_after(*dts.last().unwrap(), input.payment_frequency, mod_anchor, *sm_pair)
                        };
                        let p_int = if sb <= 0 {
                            0
                        } else if input.billing_model == BillingModel::MonthlyOnBalance {
                            let num = (sb as i128) * (mod_rate_m as i128);
                            let den = (ppy_u32 as i128) * 1_000_000i128;
                            i128_to_i64_checked(round_rational(num, den, input.rounding_mode), "modMobInt")?
                        } else {
                            try_interest_cents_exact(
                                sb,
                                mod_rate_m,
                                prev,
                                due_d,
                                input.convention,
                                input.rounding_mode,
                                mod_anchor_opt,
                                ppy_u32,
                            )?
                        };
                        si_rem = checked_add_i64(si_rem, p_int, "modIntRem")?;
                        let need = checked_add_i64(checked_add_i64(sb, s_sa, "modNeed")?, si_rem, "modNeed")?;
                        dts.push(due_d);
                        if p >= need {
                            break;
                        }
                        if k >= 2 && p <= p_int && si_rem > mod_open_int {
                            return Err(format!(
                                "MODIFY '{}' paymentCents {} is less than periodic interest ({}¢) and will never amortize",
                                mv.id, p, p_int
                            ));
                        }
                        let pi = p.min(si_rem);
                        si_rem -= pi;
                        let rem1 = p - pi;
                        let pp = rem1.min(sb);
                        sb -= pp;
                        let rem2 = rem1 - pp;
                        let psa = rem2.min(s_sa);
                        s_sa -= psa;
                        prev = due_d;
                        k += 1;
                    }
                    if dts.is_empty() {
                        dts.push(mv.first_due);
                    }
                    (dts, p)
                }
                (None, None) => unreachable!("validated upfront"),
            };

            // Build the new bills starting from `mv.eff` -> `new_due_dates`
            let mut sb = mod_prin;
            let mut si_rem = mod_open_int;
            let mut prev = mv.eff;
            let mut tot_rem_int = mod_open_int;
            let mut last_bill_pmt = 0i64;
            let n_new = new_due_dates.len();
            for (j, &due_d) in new_due_dates.iter().enumerate() {
                let p_int = if sb <= 0 {
                    0
                } else if input.billing_model == BillingModel::MonthlyOnBalance {
                    let num = (sb as i128) * (mod_rate_m as i128);
                    let den = (ppy_u32 as i128) * 1_000_000i128;
                    i128_to_i64_checked(round_rational(num, den, input.rounding_mode), "modMobInt")?
                } else {
                    try_interest_cents_exact(
                        sb,
                        mod_rate_m,
                        prev,
                        due_d,
                        input.convention,
                        input.rounding_mode,
                        mod_anchor_opt,
                        ppy_u32,
                    )?
                };
                tot_rem_int = checked_add_i64(tot_rem_int, p_int, "modTotRemInt")?;
                let tot_i = checked_add_i64(si_rem, p_int, "modSchedInt")?;
                let (si, sp) = if j + 1 == n_new {
                    si_rem = 0;
                    (tot_i, checked_add_i64(sb, mod_sa, "modFinalPrin")?)
                } else {
                    let ib = tot_i.min(solved_pmt);
                    si_rem = tot_i - ib;
                    (ib, (solved_pmt - ib).min(sb))
                };
                let closing = (sb - sp).max(0);
                let td = checked_add_i64(si, sp, "modBillTotal")?;
                if j + 1 == n_new {
                    last_bill_pmt = td;
                }
                let open_d = if input.pre_bill_days > 0 {
                    let sh = due_d.add_days(-(input.pre_bill_days as i64));
                    if sh < prev { prev } else { sh }
                } else {
                    due_d
                };
                let new_no = (b_list.len() + 1) as u32;
                bd_list.push((open_d, due_d));
                dc_list.push(si_rem);
                nb_list.push(0);
                ae_list.push(0);
                pa_list.push(mod_anchor);
                io_flags.push(false);
                skipped_month_int.borrow_mut().push(0);
                period_freqs_cell.borrow_mut().push(mod_freq);
                b_list.push(ServicingBill {
                    bill_no: new_no,
                    period_start: prev.to_iso(),
                    open_date: open_d.to_iso(),
                    due_date: due_d.to_iso(),
                    annual_rate_bps: (mod_rate_m + 50) / 100,
                    annual_rate_pct: (mod_rate_m as f64) / 10_000.0,
                    opening_balance_cents: sb,
                    balance_mod_cents: 0,
                    scheduled_interest_cents: si,
                    scheduled_fees_cents: 0,
                    scheduled_principal_cents: sp,
                    total_due_cents: td,
                    paid_interest_cents: 0,
                    paid_fees_cents: 0,
                    paid_principal_cents: 0,
                    total_paid_cents: 0,
                    remaining_due_cents: td,
                    closing_balance_cents: closing,
                    status: "UPCOMING".into(),
                    days_past_due: 0,
                    split_payment: false,
                    payments: Vec::new(),
                    change_ids: vec![mv.id.clone()],
                    late_fee_credit_cents: 0,
                });
                sb = closing;
                prev = due_d;
            }
            *cur_reg_pmt = solved_pmt;
            mod_recs.push(ServicingModificationRecord {
                id: mv.id.clone(),
                effective_date: mv.eff.to_iso(),
                first_due_date: mv.first_due.to_iso(),
                new_principal_cents: mod_prin,
                set_aside_cents: mod_sa,
                annual_rate_pct: (mod_rate_m as f64) / 10_000.0,
                payment_cents: solved_pmt,
                payments: n_new as u32,
                last_due_date: new_due_dates.last().map(|d| d.to_iso()).unwrap_or_default(),
                last_payment_cents: last_bill_pmt,
                total_remaining_interest_cents: tot_rem_int,
            });
        }
        Ok(applied_any)
    };

    // #145 Missing #5: Chronological payment-frequency change (`MONTHLY` -> `BI_WEEKLY`, `WEEKLY`, `SEMI_MONTHLY`, etc.).
    let mut frequency_idx = 0usize;
    #[allow(clippy::too_many_arguments)]
    let apply_frequency_up_to = |cutoff: Ymd,
                                 strict_before: bool,
                                 f_idx: &mut usize,
                                 prin: i64,
                                 unpaid_int: i64,
                                 sa_cents: i64,
                                 cur_reg_pmt: &mut i64,
                                 b_list: &mut Vec<ServicingBill>,
                                 bd_list: &mut Vec<(Ymd, Ymd)>,
                                 dc_list: &mut Vec<i64>,
                                 nb_list: &mut Vec<i64>,
                                 ae_list: &mut Vec<i64>,
                                 pa_list: &mut Vec<u8>,
                                 io_flags: &mut Vec<bool>,
                                 post_anc: &mut u8,
                                 sm_pair: &mut [u8; 2]|
     -> Result<bool, String> {
        let mut applied_any = false;
        while *f_idx < frequency_events.len()
            && (if strict_before {
                frequency_events[*f_idx].eff < cutoff
            } else {
                frequency_events[*f_idx].eff <= cutoff
            })
        {
            let fe = frequency_events[*f_idx].clone();
            *f_idx += 1;
            applied_any = true;
            let old_last_due = bd_list.last().map(|&(_, d)| d).unwrap_or(fe.first_due);
            let keep_len = bd_list.iter().take_while(|&&(_, d)| d <= fe.eff).count();
            let open_prin: i64 = b_list
                .iter()
                .zip(bd_list.iter())
                .take(keep_len)
                .filter(|(b, &(_, d))| d <= fe.eff && b.remaining_due_cents > 0)
                .map(|(b, _)| (b.scheduled_principal_cents - b.paid_principal_cents).max(0))
                .sum();
            let open_int: i64 = b_list
                .iter()
                .zip(bd_list.iter())
                .take(keep_len)
                .filter(|(b, &(_, d))| d <= fe.eff && b.remaining_due_cents > 0)
                .map(|(b, _)| (b.scheduled_interest_cents - b.paid_interest_cents).max(0))
                .sum();
            let carry_np = if keep_len > 0 { dc_list.get(keep_len - 1).copied().unwrap_or(0) } else { 0 };
            let carry_nb = if keep_len > 0 { nb_list.get(keep_len - 1).copied().unwrap_or(0) } else { 0 };
            let carry_ae = if keep_len > 0 { ae_list.get(keep_len - 1).copied().unwrap_or(0) } else { 0 };

            b_list.truncate(keep_len);
            bd_list.truncate(keep_len);
            dc_list.truncate(keep_len);
            nb_list.truncate(keep_len);
            ae_list.truncate(keep_len);
            pa_list.truncate(keep_len);
            io_flags.truncate(keep_len);
            skipped_month_int.borrow_mut().truncate(keep_len);
            period_freqs_cell.borrow_mut().truncate(keep_len);
            io_end.set(io_end.get().min(keep_len));
            io_taken_off.borrow_mut().retain(|&no, _| no as usize <= keep_len);
            skipped_set.borrow_mut().retain(|&no| no as usize <= keep_len);
            if keep_len > 0 {
                dc_list[keep_len - 1] = 0;
                nb_list[keep_len - 1] = 0;
                ae_list[keep_len - 1] = 0;
            }
            let first_period_start = bd_list.last().map(|&(_, d)| d).unwrap_or(schedule_start);

            let new_freq = fe.payment_frequency;
            let new_ppy = new_freq.periods_per_year_u32();
            let new_anchor = fe.due_day.unwrap_or(fe.first_due.day);
            let new_sm_pair = fe
                .due_days
                .unwrap_or_else(|| PaymentFrequency::default_semi_monthly_pair(fe.first_due.day));
            active_freq_cell.set(new_freq);
            *post_anc = new_anchor;
            if new_freq == PaymentFrequency::SemiMonthly {
                *sm_pair = new_sm_pair;
            }
            let new_anchor_opt = if use_anchor_for_conv { Some(new_anchor) } else { None };
            let freq_rate_m = rate_timeline.contract_rate_at(fe.eff).0;
            let freq_prin = (prin - open_prin).max(0);
            let freq_int = (unpaid_int - open_int + carry_np + carry_nb + carry_ae).max(0);
            let max_rem = new_freq.max_payments().saturating_sub(keep_len as u32).max(1);

            let build_n_dates = |n: u32| -> Vec<Ymd> {
                let mut out = Vec::with_capacity(n as usize);
                if n == 0 {
                    return out;
                }
                out.push(fe.first_due);
                for k in 1..n {
                    let prev_d = *out.last().unwrap();
                    let next_d = if new_freq == PaymentFrequency::Monthly {
                        fe.first_due.add_months(k as i32, Some(new_anchor))
                    } else {
                        next_due_date_after(prev_d, new_freq, new_anchor, new_sm_pair)
                    };
                    out.push(next_d);
                }
                out
            };

            let sim_freq = |due_list: &[Ymd], pmt_c: i64| -> Result<i64, String> {
                let mut sb = freq_prin;
                let mut si_rem = freq_int;
                let mut s_sa = sa_cents;
                let mut prev = first_period_start;
                let mut last_pmt = 0i64;
                for (i, &due_d) in due_list.iter().enumerate() {
                    let p_int = if sb <= 0 {
                        0
                    } else if input.billing_model == BillingModel::MonthlyOnBalance {
                        let num = (sb as i128) * (freq_rate_m as i128);
                        let den = (new_ppy as i128) * 1_000_000i128;
                        i128_to_i64_checked(round_rational(num, den, input.rounding_mode), "freqMobInt")?
                    } else {
                        try_interest_cents_exact(
                            sb,
                            freq_rate_m,
                            prev,
                            due_d,
                            input.convention,
                            input.rounding_mode,
                            new_anchor_opt,
                            new_ppy,
                        )?
                    };
                    si_rem = checked_add_i64(si_rem, p_int, "freqIntRem")?;
                    let need = checked_add_i64(checked_add_i64(sb, s_sa, "freqNeed")?, si_rem, "freqNeed")?;
                    if i + 1 == due_list.len() || pmt_c >= need {
                        last_pmt = need;
                        break;
                    }
                    let pi = pmt_c.min(si_rem);
                    si_rem -= pi;
                    let rem1 = pmt_c - pi;
                    let pp = rem1.min(sb);
                    sb -= pp;
                    let rem2 = rem1 - pp;
                    let psa = rem2.min(s_sa);
                    s_sa -= psa;
                    last_pmt = pmt_c;
                    prev = due_d;
                }
                Ok(last_pmt)
            };

            let (new_due_dates, solved_pmt) = if let Some(n) = fe.payments {
                if n > max_rem {
                    return Err(format!(
                        "FREQUENCY '{}' total payments {} exceed {} limit",
                        fe.id,
                        keep_len + n as usize,
                        new_freq.max_payments()
                    ));
                }
                let dts = build_n_dates(n);
                let pmt = if let Some(pc_c) = fe.payment_cents {
                    pc_c
                } else if fe.payment_rule == TermChangePaymentRule::Keep {
                    (*cur_reg_pmt).max(1)
                } else if freq_prin == 0 && freq_int == 0 {
                    0
                } else {
                    let gap = |p: i64| -> Result<i64, String> {
                        Ok(sim_freq(&dts, p)? - sa_cents - p)
                    };
                    let mut lo = 0i64;
                    let mut hi = (freq_prin + freq_int).max(1).saturating_mul(2).min(MAX_MONETARY_CENTS);
                    while hi < MAX_MONETARY_CENTS && gap(hi)? > 0 {
                        hi = hi.saturating_mul(2).min(MAX_MONETARY_CENTS);
                    }
                    while hi - lo > 1 {
                        let mid = lo + (hi - lo) / 2;
                        if gap(mid)? > 0 { lo = mid; } else { hi = mid; }
                    }
                    if gap(lo)?.abs() < gap(hi)?.abs() { lo } else { hi }.max(1)
                };
                (dts, pmt)
            } else if fe.payment_cents.is_some() || fe.payment_rule == TermChangePaymentRule::Keep {
                let pmt = fe.payment_cents.unwrap_or(*cur_reg_pmt).max(1);
                let mut dts = Vec::new();
                let mut sb = freq_prin;
                let mut si_rem = freq_int;
                let mut prev = first_period_start;
                let mut k = 0u32;
                while (sb > 0 || si_rem > 0) && k < max_rem {
                    let due_d = if k == 0 {
                        fe.first_due
                    } else if new_freq == PaymentFrequency::Monthly {
                        fe.first_due.add_months(k as i32, Some(new_anchor))
                    } else {
                        next_due_date_after(prev, new_freq, new_anchor, new_sm_pair)
                    };
                    let p_int = if sb <= 0 {
                        0
                    } else if input.billing_model == BillingModel::MonthlyOnBalance {
                        let num = (sb as i128) * (freq_rate_m as i128);
                        let den = (new_ppy as i128) * 1_000_000i128;
                        i128_to_i64_checked(round_rational(num, den, input.rounding_mode), "freqMobInt")?
                    } else {
                        try_interest_cents_exact(
                            sb,
                            freq_rate_m,
                            prev,
                            due_d,
                            input.convention,
                            input.rounding_mode,
                            new_anchor_opt,
                            new_ppy,
                        )?
                    };
                    si_rem = checked_add_i64(si_rem, p_int, "freqIntRem")?;
                    dts.push(due_d);
                    if pmt >= sb + si_rem {
                        sb = 0;
                        si_rem = 0;
                    } else {
                        let pi = pmt.min(si_rem);
                        si_rem -= pi;
                        let pp = (pmt - pi).min(sb);
                        sb -= pp;
                    }
                    prev = due_d;
                    k += 1;
                }
                if dts.is_empty() {
                    dts.push(fe.first_due);
                }
                (dts, pmt)
            } else {
                // Default RECALCULATE without explicit payments: fit as many new-frequency periods up to prior maturity.
                let mut dts = Vec::new();
                let mut prev = fe.first_due;
                dts.push(prev);
                let mut k = 1u32;
                while k < max_rem {
                    let next_d = if new_freq == PaymentFrequency::Monthly {
                        fe.first_due.add_months(k as i32, Some(new_anchor))
                    } else {
                        next_due_date_after(prev, new_freq, new_anchor, new_sm_pair)
                    };
                    if next_d > old_last_due {
                        break;
                    }
                    dts.push(next_d);
                    prev = next_d;
                    k += 1;
                }
                let pmt = if freq_prin == 0 && freq_int == 0 {
                    0
                } else {
                    let gap = |p: i64| -> Result<i64, String> {
                        Ok(sim_freq(&dts, p)? - sa_cents - p)
                    };
                    let mut lo = 0i64;
                    let mut hi = (freq_prin + freq_int).max(1).saturating_mul(2).min(MAX_MONETARY_CENTS);
                    while hi < MAX_MONETARY_CENTS && gap(hi)? > 0 {
                        hi = hi.saturating_mul(2).min(MAX_MONETARY_CENTS);
                    }
                    while hi - lo > 1 {
                        let mid = lo + (hi - lo) / 2;
                        if gap(mid)? > 0 { lo = mid; } else { hi = mid; }
                    }
                    if gap(lo)?.abs() < gap(hi)?.abs() { lo } else { hi }.max(1)
                };
                (dts, pmt)
            };

            let n_new = new_due_dates.len();
            let mut sb = freq_prin;
            let mut si_rem = freq_int;
            let mut prev = first_period_start;
            for (j, &due_d) in new_due_dates.iter().enumerate() {
                let p_int = if sb <= 0 {
                    0
                } else if input.billing_model == BillingModel::MonthlyOnBalance {
                    let num = (sb as i128) * (freq_rate_m as i128);
                    let den = (new_ppy as i128) * 1_000_000i128;
                    i128_to_i64_checked(round_rational(num, den, input.rounding_mode), "freqMobInt")?
                } else {
                    try_interest_cents_exact(
                        sb,
                        freq_rate_m,
                        prev,
                        due_d,
                        input.convention,
                        input.rounding_mode,
                        new_anchor_opt,
                        new_ppy,
                    )?
                };
                let tot_i = checked_add_i64(si_rem, p_int, "freqSchedInt")?;
                let (si, sp) = if j + 1 == n_new {
                    si_rem = 0;
                    (tot_i, checked_add_i64(sb, sa_cents, "freqFinalPrin")?)
                } else {
                    let ib = tot_i.min(solved_pmt);
                    si_rem = tot_i - ib;
                    (ib, (solved_pmt - ib).min(sb))
                };
                let td = checked_add_i64(si, sp, "freqTotalDue")?;
                let closing = (sb - sp.min(sb)).max(0);
                let open_d = if input.pre_bill_days > 0 {
                    let sh = due_d.add_days(-(input.pre_bill_days as i64));
                    if sh < prev { prev } else { sh }
                } else {
                    due_d
                };
                bd_list.push((open_d, due_d));
                dc_list.push(0);
                nb_list.push(0);
                ae_list.push(0);
                pa_list.push(new_anchor);
                io_flags.push(false);
                skipped_month_int.borrow_mut().push(0);
                period_freqs_cell.borrow_mut().push(new_freq);
                b_list.push(ServicingBill {
                    bill_no: (keep_len + j + 1) as u32,
                    period_start: prev.to_iso(),
                    open_date: open_d.to_iso(),
                    due_date: due_d.to_iso(),
                    annual_rate_bps: (freq_rate_m + 50) / 100,
                    annual_rate_pct: (freq_rate_m as f64) / 10_000.0,
                    opening_balance_cents: sb,
                    balance_mod_cents: 0,
                    scheduled_interest_cents: si,
                    scheduled_fees_cents: 0,
                    scheduled_principal_cents: sp,
                    total_due_cents: td,
                    paid_interest_cents: 0,
                    paid_fees_cents: 0,
                    paid_principal_cents: 0,
                    total_paid_cents: 0,
                    remaining_due_cents: td,
                    closing_balance_cents: closing,
                    status: "UPCOMING".into(),
                    days_past_due: 0,
                    split_payment: false,
                    payments: Vec::new(),
                    change_ids: vec![fe.id.clone()],
                    late_fee_credit_cents: 0,
                });
                sb = closing;
                prev = due_d;
            }
            *cur_reg_pmt = solved_pmt;
        }
        Ok(applied_any)
    };

    // Issue #97 & #119: Refresh DSI or AMORTIZED interest-only bills from actual principal timeline
    // (after extra principal, balance modifications, capitalization, or forgiveness), preserving waiting
    // skip interest (`NEXT_BILL` / `NEXT_PAYMENTS`) and moving any overpaid IO cash onto later bills.
    let refresh_io_bills = |prin_tl: &[(Ymd, i64)],
                            changed_at: Option<Ymd>,
                            use_opening_balance_at_start: bool,
                            b_list: &mut [ServicingBill],
                            bd_list: &[(Ymd, Ymd)],
                            dc_list: &mut [i64],
                            nb_list: &mut [i64],
                            ae_list: &mut [i64],
                            io_flags: &[bool],
                            pa_list: &[u8]|
     -> Result<i64, String> {
        let by_rule = !use_opening_balance_at_start;
        let touched = by_rule && !(io_taken_off.borrow().is_empty() && io_closed.borrow().is_empty());
        if active_io_periods == 0 || (prin_tl.len() <= 1 && !touched) {
            return Ok(0);
        }
        for idx in onboarding_unpaid_count..b_list.len() {
            if !io_flags.get(idx).copied().unwrap_or(false) {
                continue;
            }
            let period = b_list[idx].bill_no;
            let due_d = bd_list[idx].1;
            if changed_at.is_some_and(|cd| due_d <= cd) {
                continue;
            }
            let p_start = Ymd::parse(&b_list[idx].period_start).unwrap_or(schedule_start);
            if due_d <= p_start {
                continue;
            }
            let anc_opt = if use_anchor_for_conv {
                Some(pa_list.get(idx).copied().unwrap_or(effective_first_anchor))
            } else {
                None
            };
            let open_p = prin_tl
                .iter()
                .rev()
                .find(|(d, _)| *d <= p_start)
                .map(|(_, p)| *p)
                .unwrap_or(initial_balance);
            // #145 Small #8: On the first post-handoff IO bill after a mid-month handoff, preserve
            // the pre-handoff stub interest and only accrue post-handoff `[opening.asOf, due)`.
            let mid_handoff = if idx == onboarding_unpaid_count {
                opening_parsed.as_ref().and_then(|po| {
                    if po.as_of <= p_start || po.as_of >= due_d {
                        return None;
                    }
                    let pre_stub = if input.billing_model == BillingModel::DailySimpleInterest {
                        let ub_int: i64 = po
                            .op
                            .unpaid_bills
                            .iter()
                            .map(|ub| ub.remaining_interest_cents.unwrap_or(ub.remaining_cents))
                            .sum();
                        (po.op.unpaid_interest_cents - ub_int).max(0)
                    } else {
                        po.op.accrued_since_due_date_cents
                    };
                    if pre_stub > 0 {
                        Some((po.as_of, pre_stub, po.op.principal_cents))
                    } else {
                        None
                    }
                })
            } else {
                None
            };
            let mut cur_p = if let Some((hd, _, post_handoff_prin)) = mid_handoff {
                prin_tl
                    .iter()
                    .rev()
                    .find(|(d, _)| *d <= hd)
                    .map(|(_, p)| *p)
                    .unwrap_or(post_handoff_prin)
            } else {
                open_p
            };
            let mut cur_d = mid_handoff.map_or(p_start, |(hd, _, _)| hd);
            let mut period_int = mid_handoff.map_or(0i64, |(_, pre, _)| pre);
            for &(pd, np) in prin_tl {
                if pd > cur_d && pd < due_d {
                    if cur_p > 0 {
                        let (seg_i, _) = accrue_across_rates_and_anchors(
                            cur_p,
                            cur_d,
                            pd,
                            effective_base_rate_m,
                            &rate_overrides_m,
                            input.convention,
                            input.rounding_mode,
                            anc_opt,
                            &anchor_schedule,
                            ppy_u32,
                            None,
                            None,
                        )?;
                        period_int = checked_add_i64(period_int, seg_i, "ioBillInt")?;
                    }
                    cur_d = pd;
                    cur_p = np;
                } else if pd == cur_d {
                    cur_p = np;
                }
            }
            if due_d > cur_d && cur_p > 0 {
                let (tail_i, _) = accrue_across_rates_and_anchors(
                    cur_p,
                    cur_d,
                    due_d,
                    effective_base_rate_m,
                    &rate_overrides_m,
                    input.convention,
                    input.rounding_mode,
                    anc_opt,
                    &anchor_schedule,
                    ppy_u32,
                    None,
                    None,
                )?;
                period_int = checked_add_i64(period_int, tail_i, "ioBillInt")?;
            }
            if use_opening_balance_at_start {
                if skipped_set.borrow().contains(&period) {
                    let old_own = skipped_month_int
                        .borrow()
                        .get(idx)
                        .copied()
                        .unwrap_or(period_int);
                    let delta = period_int - old_own;
                    if let Some(own) = skipped_month_int.borrow_mut().get_mut(idx) {
                        *own = period_int;
                    }
                    if delta != 0 {
                        match skip_rule_of_pno(period) {
                            SkipInterestRule::Waived => {}
                            SkipInterestRule::NextBill => {
                                for j in idx..b_list.len() {
                                    if j > idx && !skipped_set.borrow().contains(&b_list[j].bill_no) {
                                        break;
                                    }
                                    nb_list[j] = (nb_list[j] + delta).max(0);
                                }
                            }
                            SkipInterestRule::NextPayments => {
                                for j in idx..b_list.len() {
                                    if j > idx && !skipped_set.borrow().contains(&b_list[j].bill_no) {
                                        break;
                                    }
                                    dc_list[j] = (dc_list[j] + delta).max(0);
                                }
                            }
                            SkipInterestRule::AtEnd => {
                                for j in idx..b_list.len() {
                                    if j + 1 < b_list.len() {
                                        ae_list[j] = (ae_list[j] + delta).max(0);
                                    } else {
                                        let fb = &mut b_list[j];
                                        fb.scheduled_interest_cents =
                                            (fb.scheduled_interest_cents + delta).max(0);
                                        fb.total_due_cents = (fb.total_due_cents + delta).max(0);
                                        fb.remaining_due_cents =
                                            (fb.total_due_cents - fb.total_paid_cents).max(0);
                                    }
                                }
                            }
                        }
                    }
                    let same_day_bm: i64 = if b_list[idx].bill_no == 1 {
                        bal_mods_as_of_snapshot
                            .iter()
                            .filter(|&&(md, _)| md == p_start)
                            .map(|&(_, a)| a)
                            .sum()
                    } else {
                        0
                    };
                    b_list[idx].opening_balance_cents = (open_p - same_day_bm).max(0);
                    b_list[idx].closing_balance_cents = cur_p;
                    continue;
                }
                if io_closed.borrow().contains(&period) {
                    continue;
                }
                let carry_prev = if idx > 0 {
                    checked_add_i64(
                        dc_list.get(idx - 1).copied().unwrap_or(0),
                        nb_list.get(idx - 1).copied().unwrap_or(0),
                        "ioBillCarry",
                    )?
                } else {
                    checked_add_i64(
                        opening_deferred_int_cell.get(),
                        opening_next_bill_int,
                        "ioBillCarry",
                    )?
                };
                period_int = checked_add_i64(period_int, carry_prev, "ioBillInt")?;
                let taken = io_taken_off.borrow().get(&period).copied().unwrap_or(0);
                period_int = (period_int - taken).max(0);
            } else {
                if let Some(own) = skipped_month_int.borrow_mut().get_mut(idx) {
                    *own = period_int;
                }
                if skipped_set.borrow().contains(&period) || io_closed.borrow().contains(&period) {
                    continue;
                }
                period_int = io_asks(idx, b_list, io_flags).0;
            }
            let b = &mut b_list[idx];
            if use_opening_balance_at_start {
                let same_day_bm: i64 = if b.bill_no == 1 {
                    bal_mods_as_of_snapshot
                        .iter()
                        .filter(|&&(md, _)| md == p_start)
                        .map(|&(_, a)| a)
                        .sum()
                } else {
                    0
                };
                b.opening_balance_cents = (open_p - same_day_bm).max(0);
                b.closing_balance_cents = cur_p;
            } else {
                b.opening_balance_cents = cur_p;
                b.closing_balance_cents = cur_p;
            }
            b.scheduled_interest_cents = period_int;
            b.scheduled_principal_cents = 0;
            let td = if input.fees_count_toward_delinquency {
                checked_add_i64(period_int, b.scheduled_fees_cents, "ioBillTotalDue")?
            } else {
                period_int
            };
            b.total_due_cents = td;
            b.remaining_due_cents = (td - b.total_paid_cents).max(0);
        }
        Ok(move_io_overpaid(b_list, io_flags, onboarding_unpaid_count))
    };

    // Helper for Issue #48 (FTC 16 CFR § 444.4): dated fee cash fills ONLY a gap the fee itself created
    // on bills already due (or on the single next future bill if this payment was large enough to cover it in full),
    // and NEVER carries leftover fee cash onto a later bill!
    // Returns the total interest cents credited across bills (used by AMORTIZED to retain pushed-out interest, #119).
    let paid_ahead_for_refund = |linked_id: Option<&str>| -> bool {
        if let Some(lid) = linked_id {
            if let Some(d) = input.deposits.iter().find(|d| d.id == lid) {
                return match d.excess_to {
                    Some(DepositExcessPolicy::NextBills) => true,
                    Some(DepositExcessPolicy::Principal) => false,
                    None => !input.convert_excess_to_principal,
                };
            }
        }
        !input.convert_excess_to_principal
    };
    let late_fee_credits: std::cell::RefCell<Vec<(String, Ymd, u32, i64)>> =
        std::cell::RefCell::new(Vec::new());
    let credit_dated_fee_gaps = |dep_id: &str,
                                 eff: Ymd,
                                 net_cash: i64,
                                 dated_fees_paid: i64,
                                 rem_before: &[i64],
                                 order: &[usize],
                                 b_list: &mut [ServicingBill],
                                 bd_list: &[(Ymd, Ymd)]|
     -> Result<i64, String> {
        if dated_fees_paid <= 0 || input.fees_count_toward_delinquency {
            return Ok(0);
        }
        let mut fee_credit = dated_fees_paid;
        let mut credited_int = 0i64;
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
                b.late_fee_credit_cents = checked_add_i64(b.late_fee_credit_cents, take, "lateFeeCreditCents")?;
                late_fee_credits.borrow_mut().push((dep_id.to_string(), eff, b.bill_no, take));
                b.remaining_due_cents = (b.remaining_due_cents - take).max(0);
                credited_int = checked_add_i64(credited_int, ci, "feePushedIntCents")?;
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
                    b.late_fee_credit_cents = checked_add_i64(b.late_fee_credit_cents, take, "lateFeeCreditCents")?;
                    late_fee_credits.borrow_mut().push((dep_id.to_string(), eff, b.bill_no, take));
                    b.remaining_due_cents = (b.remaining_due_cents - take).max(0);
                    credited_int = checked_add_i64(credited_int, ci, "feePushedIntCents")?;
                }
                break;
            }
        }
        Ok(credited_int)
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
            if !rd_str.trim().is_empty() && Ymd::parse(rd_str).is_none() {
                return Err(format!("Invalid returnedDate on deposit {}: {}", dep.id, rd_str));
            }
        }
        if let Some(red_str) = &dep.return_entered_date {
            if !red_str.trim().is_empty() && Ymd::parse(red_str).is_none() {
                return Err(format!(
                    "Invalid returnEnteredDate on deposit {}: {}",
                    dep.id, red_str
                ));
            }
        }
        if opening_parsed.is_none() && eff < start && eff <= snapshot && dep.active && !dep.is_adhoc_refund {
            warnings.push(ServicingWarning {
                code: "PAYMENT_BEFORE_START".into(),
                id: Some(dep.id.clone()),
                date: Some(eff.to_iso()),
                message: format!(
                    "Deposit '{}' effectiveDate {} precedes loan startDate {}.",
                    dep.id, eff, start
                ),
            });
        }
        indexed_deposits.push((eff, idx, dep));
    }
    indexed_deposits.sort_by_key(|(d, idx, _)| (*d, *idx));

    // #147: Separate forward-dated cash refunds (default CASH_REFUND with refund.effectiveDate >= dep.effectiveDate)
    // and standalone `isAdhocRefund` deposits so they execute chronologically on their own date without
    // back-dating interest or turning prior paid bills delinquent.
    struct ForwardCashRefund<'a> {
        eff: Ymd,
        idx: usize,
        refund: ServicingRefund,
        linked_dep_id: Option<String>,
        adhoc_dep: Option<&'a ServicingDeposit>,
    }
    let mut forward_refunds: Vec<ForwardCashRefund<'_>> = Vec::new();
    for &(dep_eff, idx, dep) in &indexed_deposits {
        let returned_as_of = deposit_returned_as_of(dep, snapshot, as_known_on)?;
        if !dep.active || returned_as_of || dep_eff > snapshot {
            continue;
        }
        if dep.is_adhoc_refund {
            if dep.amount_cents > 0 {
                forward_refunds.push(ForwardCashRefund {
                    eff: dep_eff,
                    idx,
                    refund: ServicingRefund {
                        id: dep.id.clone(),
                        effective_date: dep_eff.to_iso(),
                        entered_date: dep.entered_date.clone(),
                        amount_cents: dep.amount_cents,
                        reason: dep.note.clone(),
                        mode: RefundMode::CashRefund,
                    },
                    linked_dep_id: None,
                    adhoc_dep: Some(dep),
                });
            }
            continue;
        }
        let mut backdated_sum = 0i64;
        for r in &dep.refunds {
            if !event_known_on(&r.entered_date, as_known_on)? {
                continue;
            }
            if let Some(rd) = Ymd::parse(&r.effective_date) {
                if rd <= snapshot && (r.mode == RefundMode::BackdatedReversal || rd <= dep_eff) {
                    backdated_sum = checked_add_i64(backdated_sum, r.amount_cents.max(0), "refundedCents")?;
                }
            }
        }
        let mut avail = (dep.amount_cents - backdated_sum).max(0);
        let mut dep_fwd: Vec<(Ymd, ServicingRefund)> = Vec::new();
        for r in &dep.refunds {
            if !event_known_on(&r.entered_date, as_known_on)? {
                continue;
            }
            if let Some(rd) = Ymd::parse(&r.effective_date) {
                if rd <= snapshot && r.mode == RefundMode::CashRefund && rd > dep_eff {
                    dep_fwd.push((rd, r.clone()));
                }
            }
        }
        dep_fwd.sort_by_key(|&(d, _)| d);
        for (rd, r) in dep_fwd {
            let amt = r.amount_cents.max(0).min(avail);
            avail -= amt;
            if amt > 0 {
                let mut rc = r;
                rc.amount_cents = amt;
                forward_refunds.push(ForwardCashRefund {
                    eff: rd,
                    idx,
                    refund: rc,
                    linked_dep_id: Some(dep.id.clone()),
                    adhoc_dep: None,
                });
            }
        }
    }
    forward_refunds.sort_by_key(|ev| (ev.eff, ev.idx));
    let mut processed_fwd_refund = vec![false; forward_refunds.len()];
    let mut settled_origination_fee_rebate_cents = 0i64;
    let opening_stub_opt: Option<(Ymd, i64)> = opening_parsed
        .as_ref()
        .filter(|po| po.op.accrued_since_due_date_cents > 0)
        .map(|po| (po.as_of, po.op.accrued_since_due_date_cents));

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

    let mut dsi_principal = initial_balance;
    let mut dsi_unpaid_interest = opening_unpaid_interest;
    let mut dsi_cursor = schedule_start;
    let mut dsi_bal_mod_idx = 0usize;
    let mut paid_off_date: Option<Ymd> = None;
    let mut amort_paid_off = false;
    let mut amort_settled_on: Option<Ymd> = None;
    let mut amort_closing_deposits: Vec<String> = Vec::new();
    let mut bill_reopen_due_floor: Vec<Option<Ymd>> = vec![None; bills.len()];
    let mut settled_on_any: Option<Ymd> = None;
    let mut reopened_on_any: Option<Ymd> = None;
    let mut amort_forgiven_prin = 0i64;
    let mut amort_forgiven_int = 0i64;
    let mut amort_opening_int_remaining = opening_unpaid_interest;
    let mut total_installment_cash_paid_all_due = 0i64;

    let mut mob_closing_last_assessed: Option<Ymd> = None;
    let mut mob_closing_billed_unpaid_interest: i64 = 0;
    let mut closing_at_end_int: i64 = 0;
    let mut closing_next_bill_int: i64 = 0;
    let mut closing_at_end_int_for_snap: i64 = 0;
    let mut mob_closing_stub_interest: i64 = 0;
    let mut dsi_closing_unpaid_interest: i64 = opening_unpaid_interest;
    let mut dsi_closing_carry: Option<DsiExactCarry> = None;
    let mut dsi_closing_stretch_origin: Option<(Ymd, i64)> = None;
    let mut dsi_wbp_closing_state: Option<WithinBillingPeriodAccrual> = None;
    let mut amort_unapplied_int_credit_final: i64 = 0;
    let mut amort_fee_pushed_int_final: i64 = 0;
    let mut amort_io_overpaid_credit_final: i64 = 0;
    let mut amort_prin_timeline_final: Vec<(Ymd, i64)> = Vec::new();
    let mut amort_post_near_payoff_final: Option<(Ymd, i64, i64)> = None;

    if let Some(cancel_d) = cancel_date_as_of {
        // Canceled loan (#40): reverse all interest, zero principal, return all applied cash as overpayment
        for (eff, _, dep) in &indexed_deposits {
            let returned_as_of = deposit_returned_as_of(dep, snapshot, as_known_on)?;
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
        let mut cap_idx = 0usize;
        let mut sa_idx = 0usize;
        let mut dsi_at_end_deferred_int = opening_at_end_int;
        let mut dsi_at_end_released = false;
        if opening_next_bill_int > 0 {
            dsi_unpaid_interest = checked_add_i64(
                dsi_unpaid_interest,
                opening_next_bill_int,
                "dsiOpeningNextBillInt",
            )?;
        }
        if opening_parsed.as_ref().is_some_and(|po| po.op.payments_left == 0) && dsi_at_end_deferred_int > 0 {
            dsi_unpaid_interest = checked_add_i64(
                dsi_unpaid_interest,
                dsi_at_end_deferred_int,
                "dsiOpeningAtEndInt",
            )?;
            dsi_at_end_deferred_int = 0;
            dsi_at_end_released = true;
        }
        let mut dsi_prin_timeline: Vec<(Ymd, i64)> = vec![(schedule_start, initial_balance)];
        let has_rate_change_on_start = rate_overrides_m.iter().any(|&(d, _)| d == schedule_start);
        let mut dsi_wbp_state = if input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod {
            opening_exact_carry
                .filter(|_| !has_rate_change_on_start)
                .map(WithinBillingPeriodAccrual::from_carry)
                .unwrap_or_else(WithinBillingPeriodAccrual::new)
        } else {
            WithinBillingPeriodAccrual::new()
        };
        let mut dsi_stretch_carry: Option<DsiExactCarry> = if matches!(
            input.interest_rounding_rule,
            DsiInterestRoundingRule::PerPayment | DsiInterestRoundingRule::KeepFraction
        ) && !has_rate_change_on_start
        {
            opening_exact_carry
        } else {
            None
        };
        let final_due_date_dsi = bill_dates.last().map(|&(_, d)| d);
        // Issue #97 & #119: Refresh DSI interest-only bills using hoisted `refresh_io_bills` (which moves overpaid cash forward).
        let refresh_dsi_io_bills = |prin_tl: &[(Ymd, i64)],
                                    b_list: &mut [ServicingBill],
                                    bd_list: &[(Ymd, Ymd)],
                                    io_flags: &[bool],
                                    pa_list: &[u8]|
         -> Result<(), String> {
            let _ = refresh_io_bills(
                prin_tl,
                None,
                false,
                b_list,
                bd_list,
                &mut [],
                &mut [],
                &mut [],
                io_flags,
                pa_list,
            )?;
            Ok(())
        };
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
                        effective_anchor_opt,
                        &anchor_schedule,
                        ppy_u32,
                        stretch_carry.take(),
                        Some(lines),
                        Some(note),
                    )?;
                    *stretch_carry = if input.interest_rounding_rule == DsiInterestRoundingRule::KeepFraction {
                        next_carry.map(DsiExactCarry::keep_fraction_only)
                    } else {
                        next_carry
                    };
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
                let at_end_iv = at_end_skip_intervals
                    .iter()
                    .find(|&&(a, b)| cur >= a && seg_end <= b)
                    .copied();
                let in_at_end = at_end_iv.is_some();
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
                        effective_anchor_opt,
                        &anchor_schedule,
                        ppy_u32,
                        if at_end_iv.is_some_and(|(a, _)| cur == a) {
                            None
                        } else {
                            stretch_carry.take()
                        },
                        Some(lines),
                        Some(if in_at_end { "DSI skipped period interest (AT_END)" } else { note }),
                    )?;
                    // Inside an `AT_END` period the exact fraction runs on until the skipped due date (#123).
                    *stretch_carry = if at_end_iv.is_some_and(|(_, b)| seg_end == b) {
                        None
                    } else {
                        nc
                    };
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

        let bal_mod_reopens_dsi: std::cell::RefCell<Vec<(Ymd, i64)>> = std::cell::RefCell::new(Vec::new());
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
                              prin_tl: &mut Vec<(Ymd, i64)>,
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
                let before_mod_was_zero = *prin == 0;
                *prin = checked_add_i64(*prin, amt, "dsiPrincipalCents")?.max(0);
                *stretch_carry = None;
                prin_tl.push((md, *prin));
                if *prin > MAX_MONETARY_CENTS {
                    return Err(format!("DSI principal exceeds {}", MAX_MONETARY_CENTS));
                }
                if amt > 0 && *prin > 0 && before_mod_was_zero {
                    bal_mod_reopens_dsi.borrow_mut().push((md, amt));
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
                                       skip_rem_on_cutoff: bool,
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
                                       prin_tl: &mut Vec<(Ymd, i64)>,
                                       sa_cents: &mut i64,
                                       lines: &mut Vec<AccrualStretchLine>|
         -> Result<(), String> {
            while *f_idx < forgive_events.len()
                && (forgive_events[*f_idx].0 < cutoff
                    || (forgive_events[*f_idx].0 == cutoff
                        && (!skip_rem_on_cutoff || !forgive_events[*f_idx].5)))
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
                        prin_tl,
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
                        checked_add_i64(
                            checked_add_i64(*prin, *sa_cents, "totalForgivenCents")?,
                            forg_int,
                            "totalForgivenCents",
                        )?,
                        rem_fees,
                        "totalForgivenCents",
                    )?;
                    *total_forg = checked_add_i64(*total_forg, forg_now, "totalForgivenCents")?;
                    *prin = 0;
                    *sa_cents = 0;
                    *unpaid_int = 0;
                    *at_end_int = 0;
                    *stretch_carry = None;
                    prin_tl.push((fd, 0));
                    if closed.is_none() {
                        *closed = Some(fd);
                    }
                } else {
                    let df_p = fp.min(*prin);
                    *prin -= df_p;
                    if df_p > 0 {
                        *stretch_carry = None;
                        prin_tl.push((fd, *prin));
                    }
                    // Issue #50: full forgiven interest carries forward as interest credit if larger than current accrued
                    let df_i = fi;
                    *unpaid_int = checked_sub_i64(*unpaid_int, df_i, "dsiForgivenInterest")?;
                    io_take_off(fd, df_i, true, b_list, cur_bill_dates);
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

        // Chronological ADD_TO_PRINCIPAL & SET_ASIDE helper for DSI (#96)
        let apply_dsi_cap_and_set_aside_up_to = |cutoff: Ymd,
                                                 strict_before: bool,
                                                 c_idx: &mut usize,
                                                 s_idx: &mut usize,
                                                 a_idx: &mut usize,
                                                 prin: &mut i64,
                                                 unpaid_int: &mut i64,
                                                 at_end_int: &mut i64,
                                                 at_end_rel: &mut bool,
                                                 sa_cents: &mut i64,
                                                 tot_cap_prin: &mut i64,
                                                 tot_sa_prin: &mut i64,
                                                 tot_sa_int: &mut i64,
                                                 cursor: &mut Ymd,
                                                 m_idx: &mut usize,
                                                 wbp: &mut WithinBillingPeriodAccrual,
                                                 stretch_carry: &mut Option<DsiExactCarry>,
                                                 cur_bill_dates: &[(Ymd, Ymd)],
                                                 b_list: &mut [ServicingBill],
                                                 prin_tl: &mut Vec<(Ymd, i64)>,
                                                 df_list: &mut [DatedFeeState],
                                                 lines: &mut Vec<AccrualStretchLine>|
         -> Result<(), String> {
            loop {
                let next_c = if *c_idx < add_to_principal_events.len()
                    && (if strict_before {
                        add_to_principal_events[*c_idx].eff < cutoff
                    } else {
                        add_to_principal_events[*c_idx].eff <= cutoff
                    })
                {
                    Some(add_to_principal_events[*c_idx].eff)
                } else {
                    None
                };
                let next_s = if *s_idx < set_aside_events.len()
                    && (if strict_before {
                        set_aside_events[*s_idx].eff < cutoff
                    } else {
                        set_aside_events[*s_idx].eff <= cutoff
                    })
                {
                    Some(set_aside_events[*s_idx].eff)
                } else {
                    None
                };
                match (next_c, next_s) {
                    (None, None) => break,
                    (Some(cd), s_opt) if s_opt.is_none_or(|sd| cd <= sd) => {
                        let ev = add_to_principal_events[*c_idx].clone();
                        *c_idx += 1;
                        if cd >= *cursor {
                            advance_dsi_to(
                                cd, prin, unpaid_int, at_end_int, at_end_rel, cursor, m_idx, wbp,
                                stretch_carry, cur_bill_dates, prin_tl, lines,
                            )?;
                        }
                        apply_int_adjs_up_to(cd, a_idx, prin, unpaid_int)?;
                        let mut added_p = 0i64;
                        if let Some(amt) = ev.interest {
                            let avail = (*unpaid_int).max(0);
                            let cap_i = match amt {
                                AddToPrincipalAmount::All => avail,
                                AddToPrincipalAmount::Cents(c) => c.min(avail),
                            };
                            if cap_i > 0 {
                                *unpaid_int -= cap_i;
                                added_p = checked_add_i64(added_p, cap_i, "dsiCapInterest")?;
                                // Issue #114: Lower past-due bills' remaining interest FIFO so the same dollars
                                // are never both past due and capitalized into principal (matches AMORTIZED).
                                let mut rem_cap_b = cap_i;
                                for (b, &(_, due_y)) in b_list.iter_mut().zip(cur_bill_dates.iter()) {
                                    if rem_cap_b <= 0 || due_y > cd {
                                        break;
                                    }
                                    let bi_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                                    let take = rem_cap_b.min(bi_rem).min(b.remaining_due_cents);
                                    if take > 0 {
                                        b.scheduled_interest_cents -= take;
                                        b.total_due_cents = (b.total_due_cents - take).max(0);
                                        b.remaining_due_cents = (b.remaining_due_cents - take).max(0);
                                        if b.remaining_due_cents == 0 {
                                            b.days_past_due = 0;
                                            b.status = "PAID".into();
                                        }
                                        *io_taken_off.borrow_mut().entry(b.bill_no).or_insert(0) += take;
                                        rem_cap_b -= take;
                                    }
                                }
                                io_take_off(cd, rem_cap_b, false, b_list, cur_bill_dates);
                            }
                        }
                        if let Some(f_amt) = ev.fees {
                            let mut rem_f = match f_amt {
                                AddToPrincipalAmount::All => i64::MAX,
                                AddToPrincipalAmount::Cents(c) => c,
                            };
                            for df in df_list.iter_mut() {
                                if rem_f <= 0 {
                                    break;
                                }
                                if df.effective_date <= cd && df.waived_date.is_none_or(|w| cd < w) {
                                    let u = (df.amount_cents - df.paid_cents).max(0);
                                    let take = rem_f.min(u);
                                    if take > 0 {
                                        df.amount_cents -= take;
                                        rem_f -= take;
                                        added_p = checked_add_i64(added_p, take, "dsiCapFees")?;
                                    }
                                }
                            }
                        }
                        if added_p > 0 {
                            *prin = checked_add_i64(*prin, added_p, "dsiPrincipalCents")?;
                            *tot_cap_prin = checked_add_i64(*tot_cap_prin, added_p, "totalCapitalizedPrincipal")?;
                            *stretch_carry = None;
                            prin_tl.push((cd, *prin));
                            principal_moves.borrow_mut().push((cd, added_p));
                        }
                    }
                    (_, Some(sd)) => {
                        let ev = set_aside_events[*s_idx].clone();
                        *s_idx += 1;
                        if sd >= *cursor {
                            advance_dsi_to(
                                sd, prin, unpaid_int, at_end_int, at_end_rel, cursor, m_idx, wbp,
                                stretch_carry, cur_bill_dates, prin_tl, lines,
                            )?;
                        }
                        apply_int_adjs_up_to(sd, a_idx, prin, unpaid_int)?;
                        let sa_p = ev.principal_cents.min(*prin);
                        if sa_p > 0 {
                            *prin -= sa_p;
                            *sa_cents = checked_add_i64(*sa_cents, sa_p, "setAsideCents")?;
                            *tot_sa_prin = checked_add_i64(*tot_sa_prin, sa_p, "totalSetAsideFromPrin")?;
                            *stretch_carry = None;
                            prin_tl.push((sd, *prin));
                            principal_moves.borrow_mut().push((sd, -sa_p));
                        }
                        let sa_i = ev.interest_cents.min((*unpaid_int).max(0));
                        if sa_i > 0 {
                            *unpaid_int -= sa_i;
                            *sa_cents = checked_add_i64(*sa_cents, sa_i, "setAsideCents")?;
                            *tot_sa_int = checked_add_i64(*tot_sa_int, sa_i, "totalSetAsideFromInt")?;
                            // #132 Choice 2 & #131: Lower missed bills' unpaid interest FIFO (all bill types) and track IO remainder.
                            let mut rem_sa_b = sa_i;
                            for (i, b) in b_list.iter_mut().enumerate() {
                                if rem_sa_b <= 0 || cur_bill_dates[i].1 > sd {
                                    break;
                                }
                                let bi_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                                let take = rem_sa_b.min(bi_rem).min(b.remaining_due_cents);
                                if take > 0 {
                                    b.scheduled_interest_cents -= take;
                                    b.total_due_cents = (b.total_due_cents - take).max(0);
                                    b.remaining_due_cents = (b.remaining_due_cents - take).max(0);
                                    if b.remaining_due_cents == 0 {
                                        b.days_past_due = 0;
                                        b.status = "PAID".into();
                                    }
                                    if i >= onboarding_unpaid_count && i < io_end.get() {
                                        *io_taken_off.borrow_mut().entry(b.bill_no).or_insert(0) += take;
                                    }
                                    rem_sa_b -= take;
                                }
                            }
                            io_take_off(sd, rem_sa_b, false, b_list, cur_bill_dates);
                        }
                    }
                    (Some(_), None) => unreachable!(),
                }
            }
            Ok(())
        };

        // Collect all distinct DSI lifecycle dates so same-day events run in strict phase order (#96, #98, #99)
        let mut dsi_lifecycle_dates: Vec<Ymd> = Vec::new();
        for &(d, _, _, _, _, _) in &forgive_events {
            dsi_lifecycle_dates.push(d);
        }
        for ev in &add_to_principal_events {
            dsi_lifecycle_dates.push(ev.eff);
        }
        for ev in &set_aside_events {
            dsi_lifecycle_dates.push(ev.eff);
        }
        for &(d, _, _) in &re_age_events {
            dsi_lifecycle_dates.push(d);
        }
        for b in &live_recalc_batches {
            if b.ev_date <= snapshot {
                dsi_lifecycle_dates.push(b.ev_date);
            }
        }
        for mv in &modify_events {
            dsi_lifecycle_dates.push(mv.eff);
        }
        for fe in &frequency_events {
            dsi_lifecycle_dates.push(fe.eff);
        }
        dsi_lifecycle_dates.sort();
        dsi_lifecycle_dates.dedup();
        let mut dsi_lc_idx = 0usize;

        for (eff, _, dep) in &indexed_deposits {
            // #147: Execute any forward-dated cash refunds / ad-hoc refunds due before this deposit (or linked/matching same-day).
            loop {
                let next_i = (0..forward_refunds.len()).find(|&i| {
                    if processed_fwd_refund[i] {
                        return false;
                    }
                    let rf = &forward_refunds[i];
                    if dep.is_adhoc_refund {
                        rf.eff < *eff || rf.adhoc_dep.is_some_and(|ad| ad.id == dep.id)
                    } else {
                        rf.eff < *eff
                            || (rf.eff == *eff
                                && rf.linked_dep_id.as_deref().is_some_and(|lid| {
                                    deposit_traces
                                        .iter()
                                        .any(|t| t.deposit_id == lid && t.applied_as_of_snapshot)
                                }))
                    }
                });
                let Some(ri) = next_i else { break; };
                processed_fwd_refund[ri] = true;
                let rf_ev = &forward_refunds[ri];
                let ref_d = rf_ev.eff;
                while dsi_lc_idx < dsi_lifecycle_dates.len() && dsi_lifecycle_dates[dsi_lc_idx] < ref_d {
                    let d = dsi_lifecycle_dates[dsi_lc_idx];
                    dsi_lc_idx += 1;
                    if d >= dsi_cursor {
                        advance_dsi_to(
                            d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                            &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                            &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut dsi_prin_timeline,
                            &mut accrual_lines,
                        )?;
                    }
                    apply_int_adjs_up_to(d, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest)?;
                }
                if ref_d >= dsi_cursor {
                    advance_dsi_to(
                        ref_d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                        &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                        &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut dsi_prin_timeline,
                        &mut accrual_lines,
                    )?;
                }
                for (md, amt) in bal_mod_reopens_dsi.borrow_mut().drain(..) {
                    if let Some(po_d) = paid_off_date {
                        settled_on_any = settled_on_any.or(Some(po_d));
                        reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                        paid_off_date = None;
                        rebuild_reopened_bills_after_payoff(
                            po_d, md, amt, 0, true, false, active_regular_pmt,
                            input.billing_model, input.convention, input.rounding_mode,
                            use_anchor_for_conv, effective_first_anchor,
                            effective_base_rate_m, &rate_overrides_m, &anchor_schedule,
                            &period_anchor_days, &period_freqs_cell.borrow(), active_freq_cell.get(),
                            active_sm_pair, false, &mut bills, &bill_dates,
                            &mut deposit_traces, &mut bill_reopen_due_floor,
                        )?;
                    }
                }
                let was_paid_off = dsi_principal == 0 && set_aside_cents == 0 && dsi_unpaid_interest <= 0;
                split_bill_lines_like_payments(&mut bills, &mut deposit_traces);
                let (rev_prin, rev_int, _rev_fees) = apply_cash_refund_event(
                    ref_d,
                    &rf_ev.refund,
                    rf_ev.linked_dep_id.as_deref(),
                    rf_ev.adhoc_dep,
                    was_paid_off,
                    dsi_principal,
                    &mut total_refunded_cents,
                    &mut total_overpayment_cents,
                    &mut deposit_traces,
                    &mut bills,
                    &bill_dates,
                    &mut bill_reopen_due_floor,
                    &mut dated_fees,
                )?;
                if rev_prin > 0 || rev_int > 0 {
                    let po_prev = paid_off_date;
                    if was_paid_off && settled_on_any.is_none() {
                        settled_on_any = po_prev.or(Some(ref_d));
                    }
                    if was_paid_off {
                        reopened_on_any = Some(reopened_on_any.map_or(ref_d, |e| e.max(ref_d)));
                        paid_off_date = None;
                    }
                    dsi_principal = checked_add_i64(dsi_principal, rev_prin, "dsiRefundPrin")?;
                    dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, rev_int, "dsiRefundInt")?;
                    if rev_prin > 0 {
                        dsi_stretch_carry = None;
                        dsi_prin_timeline.push((ref_d, dsi_principal));
                        principal_moves.borrow_mut().push((ref_d, rev_prin));
                    }
                    if was_paid_off {
                        rebuild_reopened_bills_after_payoff(
                            po_prev.unwrap_or(ref_d), ref_d, rev_prin, rev_int, false,
                            paid_ahead_for_refund(rf_ev.linked_dep_id.as_deref()), active_regular_pmt,
                            input.billing_model, input.convention, input.rounding_mode,
                            use_anchor_for_conv, effective_first_anchor,
                            effective_base_rate_m, &rate_overrides_m, &anchor_schedule,
                            &period_anchor_days, &period_freqs_cell.borrow(), active_freq_cell.get(),
                            active_sm_pair, false, &mut bills, &bill_dates,
                            &mut deposit_traces, &mut bill_reopen_due_floor,
                        )?;
                    } else if rev_prin > 0 {
                        refresh_dsi_io_bills(&dsi_prin_timeline, &mut bills, &bill_dates, &is_io_bill, &period_anchor_days)?;
                    }
                }
            }
            if dep.is_adhoc_refund {
                continue;
            }
            let returned_as_of = deposit_returned_as_of(dep, snapshot, as_known_on)?;
            let mut active_refunds_as_of: Vec<ServicingRefund> = Vec::new();
            let mut refunded_as_of = 0i64;
            for r in &dep.refunds {
                if !event_known_on(&r.entered_date, as_known_on)? {
                    continue;
                }
                if Ymd::parse(&r.effective_date).is_some_and(|d| {
                    d <= snapshot && (r.mode == RefundMode::BackdatedReversal || d <= *eff)
                }) {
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
            if let Some(hook) = late_fee_hook.as_deref_mut() {
                flush_late_fee_cutoffs(
                    Some(*eff),
                    hook,
                    &bills,
                    &bill_dates,
                    dsi_principal,
                    &mut dated_fees,
                    false,
                )?;
            }

            // Process all lifecycle events strictly before `*eff` (plus same-day RE_AGE before payment) in phase order
            while dsi_lc_idx < dsi_lifecycle_dates.len() && dsi_lifecycle_dates[dsi_lc_idx] < *eff {
                let d = dsi_lifecycle_dates[dsi_lc_idx];
                dsi_lc_idx += 1;
                apply_forgiveness_up_to(
                    d, false, &mut forgive_idx, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                    &mut dsi_at_end_deferred_int, &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                    &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut total_forgiven_cents,
                    &mut paid_off_date, &mut dated_fees, &mut bills, &mut dsi_prin_timeline, &mut set_aside_cents,
                    &mut accrual_lines,
                )?;
                apply_dsi_cap_and_set_aside_up_to(
                    d, false, &mut cap_idx, &mut sa_idx, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                    &mut dsi_at_end_deferred_int, &mut dsi_at_end_released, &mut set_aside_cents,
                    &mut total_capitalized_principal_cents, &mut total_set_aside_from_principal_cents,
                    &mut total_set_aside_from_interest_cents, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                    &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut bills, &mut dsi_prin_timeline,
                    &mut dated_fees, &mut accrual_lines,
                )?;
                apply_re_age_up_to(
                    d, &mut re_age_idx, &mut bills, &mut bill_dates, &mut deferred_carried_after,
                    &mut next_bill_carried_after, &mut at_end_carried_after,
                    &mut period_anchor_days, &mut is_io_bill, &mut warnings, post_last_bill_anchor, active_sm_pair,
                )?;
                let lr_ctx = if live_recalc_idx < live_recalc_batches.len()
                    && live_recalc_batches[live_recalc_idx].ev_date <= d
                {
                    let mut p_tmp = dsi_principal;
                    let mut ui_tmp = dsi_unpaid_interest;
                    let mut ae_tmp = dsi_at_end_deferred_int;
                    let mut aer_tmp = dsi_at_end_released;
                    let mut cur_tmp = dsi_cursor;
                    let mut bm_tmp = dsi_bal_mod_idx;
                    let mut wbp_tmp = dsi_wbp_state.clone();
                    let mut carry_tmp = dsi_stretch_carry;
                    let mut ptl_tmp = Vec::new();
                    let mut lines_tmp = Vec::new();
                    if d >= cur_tmp {
                        advance_dsi_to(
                            d, &mut p_tmp, &mut ui_tmp, &mut ae_tmp, &mut aer_tmp, &mut cur_tmp,
                            &mut bm_tmp, &mut wbp_tmp, &mut carry_tmp, &bill_dates, &mut ptl_tmp,
                            &mut lines_tmp,
                        )?;
                    }
                    let mut ia_tmp = int_adj_idx;
                    apply_int_adjs_up_to(d, &mut ia_tmp, &mut p_tmp, &mut ui_tmp)?;
                    let use_pre = bm_tmp == dsi_bal_mod_idx && ia_tmp == int_adj_idx;
                    if use_pre {
                        LiveRecalcContext {
                            real_principal: dsi_principal,
                            interest_to: Some((dsi_cursor, dsi_unpaid_interest, dsi_at_end_deferred_int)),
                            bal_mods_applied: dsi_bal_mod_idx,
                            cur_set_aside: set_aside_cents,
                            future_unpaid_dated_fees: 0,
                            future_opening_int: 0,
                            future_int_credit: 0,
                        }
                    } else {
                        LiveRecalcContext {
                            real_principal: p_tmp,
                            interest_to: Some((cur_tmp, ui_tmp, ae_tmp)),
                            bal_mods_applied: bm_tmp,
                            cur_set_aside: set_aside_cents,
                            future_unpaid_dated_fees: 0,
                            future_opening_int: 0,
                            future_int_credit: 0,
                        }
                    }
                } else {
                    LiveRecalcContext {
                        real_principal: dsi_principal,
                        interest_to: Some((dsi_cursor, dsi_unpaid_interest, dsi_at_end_deferred_int)),
                        bal_mods_applied: dsi_bal_mod_idx,
                        cur_set_aside: set_aside_cents,
                        future_unpaid_dated_fees: 0,
                        future_opening_int: 0,
                        future_int_credit: 0,
                    }
                };
                apply_live_recalc_up_to(
                    d, false, &mut live_recalc_idx, &mut live_recalc_occurred, &mut active_regular_pmt,
                    lr_ctx, &mut bills, &bill_dates, &mut deferred_carried_after,
                    &mut next_bill_carried_after, &mut at_end_carried_after,
                    &period_anchor_days, &is_io_bill,
                )?;
                if modify_idx < modify_events.len() && modify_events[modify_idx].eff <= d {
                    if d >= dsi_cursor {
                        advance_dsi_to(
                            d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                            &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                            &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut dsi_prin_timeline,
                            &mut accrual_lines,
                        )?;
                    }
                    apply_int_adjs_up_to(d, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest)?;
                    if apply_modify_up_to(
                        d, false, &mut modify_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                        Some(&mut dsi_at_end_deferred_int), None,
                        &mut set_aside_cents, &mut total_forgiven_cents, &mut total_capitalized_principal_cents,
                        &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents,
                        &mut active_regular_pmt, &mut bills, &mut bill_dates, &mut deferred_carried_after,
                        &mut next_bill_carried_after, &mut at_end_carried_after,
                        &mut period_anchor_days, &mut is_io_bill, &mut modifications_records,
                        &mut post_last_bill_anchor, &mut active_sm_pair,
                    )? {
                        sm_pair_cell.set(active_sm_pair);
                        dsi_stretch_carry = None;
                        dsi_prin_timeline.push((d, dsi_principal));
                    }
                }
                if frequency_idx < frequency_events.len() && frequency_events[frequency_idx].eff <= d {
                    if d >= dsi_cursor {
                        advance_dsi_to(
                            d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                            &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                            &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut dsi_prin_timeline,
                            &mut accrual_lines,
                        )?;
                    }
                    apply_int_adjs_up_to(d, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest)?;
                    if apply_frequency_up_to(
                        d, false, &mut frequency_idx, dsi_principal, dsi_unpaid_interest, set_aside_cents,
                        &mut active_regular_pmt, &mut bills, &mut bill_dates, &mut deferred_carried_after,
                        &mut next_bill_carried_after, &mut at_end_carried_after,
                        &mut period_anchor_days, &mut is_io_bill,
                        &mut post_last_bill_anchor, &mut active_sm_pair,
                    )? {
                        sm_pair_cell.set(active_sm_pair);
                        dsi_stretch_carry = None;
                    }
                }
            }
            // Same-day partial FORGIVE (forgiveRemaining: false), ADD_TO_PRINCIPAL and SET_ASIDE come before today's payment (#134).
            apply_forgiveness_up_to(
                *eff, true, &mut forgive_idx, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                &mut dsi_at_end_deferred_int, &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut total_forgiven_cents,
                &mut paid_off_date, &mut dated_fees, &mut bills, &mut dsi_prin_timeline, &mut set_aside_cents,
                &mut accrual_lines,
            )?;
            // Same-day ADD_TO_PRINCIPAL and SET_ASIDE come before today's payment too (#134).
            apply_dsi_cap_and_set_aside_up_to(
                *eff, false, &mut cap_idx, &mut sa_idx, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                &mut dsi_at_end_deferred_int, &mut dsi_at_end_released, &mut set_aside_cents,
                &mut total_capitalized_principal_cents, &mut total_set_aside_from_principal_cents,
                &mut total_set_aside_from_interest_cents, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut bills, &mut dsi_prin_timeline,
                &mut dated_fees, &mut accrual_lines,
            )?;
            // Same-day RE_AGE clears prior missed bills before applying today's payment (#51)
            apply_re_age_up_to(
                *eff, &mut re_age_idx, &mut bills, &mut bill_dates, &mut deferred_carried_after,
                &mut next_bill_carried_after, &mut at_end_carried_after,
                &mut period_anchor_days, &mut is_io_bill, &mut warnings, post_last_bill_anchor, active_sm_pair,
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
                    &mut dsi_prin_timeline,
                    &mut accrual_lines,
                )?;
            }
            // A deposit terminates the current PER_PAYMENT stretch (fresh carry starts after this payment).
            // Under KEEP_FRACTION (#145 Missing #8), retain the fractional cent while unpaid interest remains.
            if input.interest_rounding_rule != DsiInterestRoundingRule::KeepFraction {
                dsi_stretch_carry = None;
            }
            apply_int_adjs_up_to(
                effective_accrual_date,
                &mut int_adj_idx,
                &mut dsi_principal,
                &mut dsi_unpaid_interest,
            )?;
            // Refresh IO bills on real principal before reconciling payment (#97)
            for (md, amt) in bal_mod_reopens_dsi.borrow_mut().drain(..) {
                if let Some(po_d) = paid_off_date {
                    settled_on_any = settled_on_any.or(Some(po_d));
                    reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                    paid_off_date = None;
                    rebuild_reopened_bills_after_payoff(
                        po_d, md, amt, 0, true, false, active_regular_pmt,
                        input.billing_model, input.convention, input.rounding_mode,
                        use_anchor_for_conv, effective_first_anchor,
                        effective_base_rate_m, &rate_overrides_m, &anchor_schedule,
                        &period_anchor_days, &period_freqs_cell.borrow(), active_freq_cell.get(),
                        active_sm_pair, false, &mut bills, &bill_dates,
                        &mut deposit_traces, &mut bill_reopen_due_floor,
                    )?;
                }
            }
            refresh_dsi_io_bills(&dsi_prin_timeline, &mut bills, &bill_dates, &is_io_bill, &period_anchor_days)?;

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

            // The payoff quote leaves out the fee of a bill that is open but not due yet (`preBillDays`); so does a payoff.
            let mut is_payoff = false;
            // Issue #51 (AT_END) & #150 (unused interest credit): if this payment is a full payoff including at_end_deferred_int, release it now!
            if !is_principal_only && (dsi_principal > 0 || set_aside_cents > 0) {
                let fees_now = sum_unpaid_fees_at(*eff, &bills, &bill_dates, &dated_fees)?;
                let net_int_for_payoff =
                    checked_add_i64(dsi_unpaid_interest, dsi_at_end_deferred_int, "dsiPayoffNeed")?;
                let prin_and_sa = checked_add_i64(dsi_principal, set_aside_cents, "dsiPayoffNeed")?;
                let excess_int_credit = (-net_int_for_payoff).max(0).min(prin_and_sa);
                let need_with_at_end = checked_add_i64(
                    checked_add_i64(fees_now, net_int_for_payoff.max(0), "dsiPayoffNeed")?,
                    prin_and_sa - excess_int_credit,
                    "dsiPayoffNeed",
                )?;
                let pays_all_dsi = active_buckets.iter().any(|b| b == "PRINCIPAL")
                    && (active_buckets.iter().any(|b| b == "INTEREST")
                        || net_int_for_payoff <= 0)
                    && (active_buckets.iter().any(|b| b == "FEES") || fees_now == 0);
                let reb_eff = if pays_all_dsi
                    && input.origination_fee_rebate_method != OriginationFeeRebateMethod::None
                    && input.origination_fee_cents > 0
                {
                    let all_due_y: Vec<Ymd> = bill_dates.iter().map(|&(_, d)| d).collect();
                    calc_origination_fee_rebate(
                        input.origination_fee_rebate_method,
                        input.origination_fee_cents,
                        start,
                        all_due_y.last().copied(),
                        &all_due_y,
                        *eff,
                        input.rounding_mode,
                    )?
                    .min(need_with_at_end)
                } else {
                    0
                };
                if pays_all_dsi && net_cash >= need_with_at_end - reb_eff {
                    is_payoff = true;
                    if dsi_at_end_deferred_int > 0 {
                        dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, dsi_at_end_deferred_int, "dsiUnpaidInterestCents")?;
                        dsi_at_end_deferred_int = 0;
                        dsi_at_end_released = true;
                    }
                    let raw_credit = (-dsi_unpaid_interest).max(0);
                    let applied_credit = raw_credit.min(prin_and_sa);
                    if raw_credit > applied_credit {
                        warnings.push(ServicingWarning {
                            code: "INTEREST_CREDIT_EXCEEDS_BALANCE".into(),
                            id: Some(dep.id.clone()),
                            date: Some(eff.to_iso()),
                            message: format!(
                                "Unapplied interest credit ({}¢) exceeds remaining principal and set-aside ({}¢) on payoff date {}; {}¢ could not be applied against principal (record a cash refund if due).",
                                raw_credit,
                                prin_and_sa,
                                eff.to_iso(),
                                raw_credit - applied_credit
                            ),
                        });
                    }
                    if applied_credit > 0 {
                        unused_interest_credit_cents = checked_add_i64(
                            unused_interest_credit_cents,
                            applied_credit,
                            "unusedInterestCreditCents",
                        )?;
                        dsi_unpaid_interest = 0;
                        dep_int = checked_sub_i64(dep_int, applied_credit, "depositInterestCreditCents")?;
                        remaining = checked_add_i64(remaining, applied_credit, "dsiPayoffCreditBudget")?;
                    }
                    if reb_eff > 0 {
                        let max_prin_reb = (dsi_principal + set_aside_cents - applied_credit).max(0);
                        let off_p = reb_eff.min(dsi_principal).min(max_prin_reb);
                        dsi_principal -= off_p;
                        let mut r_left = reb_eff - off_p;
                        let max_sa_reb = (max_prin_reb - off_p).max(0);
                        if r_left > 0 && set_aside_cents > 0 && max_sa_reb > 0 {
                            let off_s = r_left.min(set_aside_cents).min(max_sa_reb);
                            set_aside_cents -= off_s;
                            r_left -= off_s;
                        }
                        if r_left > 0 && dsi_unpaid_interest > 0 {
                            let off_i = r_left.min(dsi_unpaid_interest);
                            dsi_unpaid_interest -= off_i;
                        }
                        settled_origination_fee_rebate_cents = reb_eff;
                    }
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
                        for (b, &(open_ymd, due_ymd)) in bills.iter_mut().zip(bill_dates.iter()) {
                            if remaining <= 0 {
                                break;
                            }
                            if open_ymd > *eff || (is_payoff && due_ymd > *eff) {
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
                        let pp1 = remaining.min(dsi_principal);
                        dsi_principal -= pp1;
                        remaining -= pp1;
                        let pp2 = if remaining > 0 && set_aside_cents > 0 {
                            let s = remaining.min(set_aside_cents);
                            set_aside_cents -= s;
                            remaining -= s;
                            s
                        } else {
                            0
                        };
                        let pp = checked_add_i64(pp1, pp2, "depositPrincipalCents")?;
                        dep_prin = checked_add_i64(dep_prin, pp, "depositPrincipalCents")?;
                        if pp1 > 0 {
                            dsi_prin_timeline.push((effective_accrual_date, dsi_principal));
                        }
                    }
                    _ => unreachable!("buckets validated upfront"),
                }
            }
            // `AT_END` interest bears no interest: cash left once principal and set-aside are paid goes to it (#123, #128).
            if !is_principal_only
                && remaining > 0
                && dsi_at_end_deferred_int > 0
                && dsi_principal == 0
                && set_aside_cents == 0
                && active_buckets.iter().any(|b| b == "INTEREST")
            {
                let pi_ae = remaining.min(dsi_at_end_deferred_int);
                dsi_at_end_deferred_int -= pi_ae;
                remaining -= pi_ae;
                dep_int = checked_add_i64(dep_int, pi_ae, "depositInterestCents")?;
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
                checked_add_i64(dep_int, dep_prin, "dsiBillBudgetCents")?.max(0)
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

            let prin_before_int = active_buckets
                .iter()
                .position(|s| s == "PRINCIPAL")
                .is_some_and(|pp| {
                    active_buckets
                        .iter()
                        .position(|s| s == "INTEREST")
                        .is_none_or(|ip| pp < ip)
                });
            let mut int_left = if is_principal_only { 0 } else { dep_int };
            let mut prin_left = if is_principal_only { 0 } else { dep_prin };

            for &bi in &bill_order {
                if bill_budget <= 0 {
                    break;
                }
                let b = &mut bills[bi];
                if b.remaining_due_cents <= 0 {
                    continue;
                }
                let (pi, pp) = if prin_before_int {
                    let f_rem_in_total = if input.fees_count_toward_delinquency {
                        (b.scheduled_fees_cents - b.paid_fees_cents).max(0)
                    } else {
                        0
                    };
                    let cap = bill_budget.min((b.remaining_due_cents - f_rem_in_total).max(0));
                    let pp = cap.min(prin_left);
                    prin_left -= pp;
                    let pi = (cap - pp).min(int_left);
                    int_left -= pi;
                    (pi, pp)
                } else {
                    let cap = bill_budget.min(b.remaining_due_cents);
                    let i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                    let p_rem = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                    let pi = cap.min(i_rem);
                    let pp = (cap - pi).min(p_rem);
                    (pi, pp)
                };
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
                let _ = credit_dated_fee_gaps(
                    &dep.id,
                    *eff,
                    net_cash,
                    if fees_only(dep) { 0 } else { dated_fees_this_dep },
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
            if dsi_principal == 0
                && set_aside_cents == 0
                && dsi_unpaid_interest == 0
                && dsi_at_end_deferred_int == 0
                && fees_still_unpaid == 0
                && paid_off_date.is_none()
            {
                paid_off_date = Some(*eff);
                drop_bill_fees_after_payoff(&mut bills, &bill_dates, *eff, input.fees_count_toward_delinquency);
            }
            if input.interest_rounding_rule == DsiInterestRoundingRule::KeepFraction
                && dsi_unpaid_interest <= 0
            {
                dsi_stretch_carry = None;
            }
            dsi_closing_stretch_origin = Some((effective_accrual_date, dsi_unpaid_interest));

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

        // Apply all remaining lifecycle events on or before snapshot in exact phase order (#50, #96, #98, #99)
        // #147: Execute remaining DSI forward-dated cash refunds / ad-hoc refunds on or before snapshot.
        loop {
            let next_i = (0..forward_refunds.len())
                .find(|&i| !processed_fwd_refund[i] && forward_refunds[i].eff <= snapshot);
            let Some(ri) = next_i else { break; };
            processed_fwd_refund[ri] = true;
            let rf_ev = &forward_refunds[ri];
            let ref_d = rf_ev.eff;
            while dsi_lc_idx < dsi_lifecycle_dates.len() && dsi_lifecycle_dates[dsi_lc_idx] < ref_d {
                let d = dsi_lifecycle_dates[dsi_lc_idx];
                dsi_lc_idx += 1;
                if d >= dsi_cursor {
                    advance_dsi_to(
                        d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                        &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                        &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut dsi_prin_timeline,
                        &mut accrual_lines,
                    )?;
                }
                apply_int_adjs_up_to(d, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest)?;
            }
            if ref_d >= dsi_cursor {
                advance_dsi_to(
                    ref_d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                    &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                    &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut dsi_prin_timeline,
                    &mut accrual_lines,
                )?;
            }
            for (md, amt) in bal_mod_reopens_dsi.borrow_mut().drain(..) {
                if let Some(po_d) = paid_off_date {
                    settled_on_any = settled_on_any.or(Some(po_d));
                    reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                    paid_off_date = None;
                    rebuild_reopened_bills_after_payoff(
                        po_d, md, amt, 0, true, false, active_regular_pmt,
                        input.billing_model, input.convention, input.rounding_mode,
                        use_anchor_for_conv, effective_first_anchor,
                        effective_base_rate_m, &rate_overrides_m, &anchor_schedule,
                        &period_anchor_days, &period_freqs_cell.borrow(), active_freq_cell.get(),
                        active_sm_pair, false, &mut bills, &bill_dates,
                        &mut deposit_traces, &mut bill_reopen_due_floor,
                    )?;
                }
            }
            let was_paid_off = dsi_principal == 0 && set_aside_cents == 0 && dsi_unpaid_interest <= 0;
            split_bill_lines_like_payments(&mut bills, &mut deposit_traces);
            let (rev_prin, rev_int, _rev_fees) = apply_cash_refund_event(
                ref_d,
                &rf_ev.refund,
                rf_ev.linked_dep_id.as_deref(),
                rf_ev.adhoc_dep,
                was_paid_off,
                dsi_principal,
                &mut total_refunded_cents,
                &mut total_overpayment_cents,
                &mut deposit_traces,
                &mut bills,
                &bill_dates,
                &mut bill_reopen_due_floor,
                &mut dated_fees,
            )?;
            if rev_prin > 0 || rev_int > 0 {
                let po_prev = paid_off_date;
                if was_paid_off && settled_on_any.is_none() {
                    settled_on_any = po_prev.or(Some(ref_d));
                }
                if was_paid_off {
                    reopened_on_any = Some(reopened_on_any.map_or(ref_d, |e| e.max(ref_d)));
                    paid_off_date = None;
                }
                dsi_principal = checked_add_i64(dsi_principal, rev_prin, "dsiRefundPrin")?;
                dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, rev_int, "dsiRefundInt")?;
                if rev_prin > 0 {
                    dsi_stretch_carry = None;
                    dsi_prin_timeline.push((ref_d, dsi_principal));
                    principal_moves.borrow_mut().push((ref_d, rev_prin));
                }
                if was_paid_off {
                    rebuild_reopened_bills_after_payoff(
                        po_prev.unwrap_or(ref_d), ref_d, rev_prin, rev_int, false,
                        paid_ahead_for_refund(rf_ev.linked_dep_id.as_deref()), active_regular_pmt,
                        input.billing_model, input.convention, input.rounding_mode,
                        use_anchor_for_conv, effective_first_anchor,
                        effective_base_rate_m, &rate_overrides_m, &anchor_schedule,
                        &period_anchor_days, &period_freqs_cell.borrow(), active_freq_cell.get(),
                        active_sm_pair, false, &mut bills, &bill_dates,
                        &mut deposit_traces, &mut bill_reopen_due_floor,
                    )?;
                } else if rev_prin > 0 {
                    refresh_dsi_io_bills(&dsi_prin_timeline, &mut bills, &bill_dates, &is_io_bill, &period_anchor_days)?;
                }
            }
        }
        while dsi_lc_idx < dsi_lifecycle_dates.len() && dsi_lifecycle_dates[dsi_lc_idx] <= snapshot {
            let d = dsi_lifecycle_dates[dsi_lc_idx];
            dsi_lc_idx += 1;
            apply_forgiveness_up_to(
                d, false, &mut forgive_idx, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                &mut dsi_at_end_deferred_int, &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut total_forgiven_cents,
                &mut paid_off_date, &mut dated_fees, &mut bills, &mut dsi_prin_timeline, &mut set_aside_cents,
                &mut accrual_lines,
            )?;
            apply_dsi_cap_and_set_aside_up_to(
                d, false, &mut cap_idx, &mut sa_idx, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                &mut dsi_at_end_deferred_int, &mut dsi_at_end_released, &mut set_aside_cents,
                &mut total_capitalized_principal_cents, &mut total_set_aside_from_principal_cents,
                &mut total_set_aside_from_interest_cents, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut bills, &mut dsi_prin_timeline,
                &mut dated_fees, &mut accrual_lines,
            )?;
            apply_re_age_up_to(
                d, &mut re_age_idx, &mut bills, &mut bill_dates, &mut deferred_carried_after,
                &mut next_bill_carried_after, &mut at_end_carried_after,
                &mut period_anchor_days, &mut is_io_bill, &mut warnings, post_last_bill_anchor, active_sm_pair,
            )?;
            let lr_ctx = if live_recalc_idx < live_recalc_batches.len()
                && live_recalc_batches[live_recalc_idx].ev_date <= d
            {
                let mut p_tmp = dsi_principal;
                let mut ui_tmp = dsi_unpaid_interest;
                let mut ae_tmp = dsi_at_end_deferred_int;
                let mut aer_tmp = dsi_at_end_released;
                let mut cur_tmp = dsi_cursor;
                let mut bm_tmp = dsi_bal_mod_idx;
                let mut wbp_tmp = dsi_wbp_state.clone();
                let mut carry_tmp = dsi_stretch_carry;
                let mut ptl_tmp = Vec::new();
                let mut lines_tmp = Vec::new();
                if d >= cur_tmp {
                    advance_dsi_to(
                        d, &mut p_tmp, &mut ui_tmp, &mut ae_tmp, &mut aer_tmp, &mut cur_tmp,
                        &mut bm_tmp, &mut wbp_tmp, &mut carry_tmp, &bill_dates, &mut ptl_tmp,
                        &mut lines_tmp,
                    )?;
                }
                let mut ia_tmp = int_adj_idx;
                apply_int_adjs_up_to(d, &mut ia_tmp, &mut p_tmp, &mut ui_tmp)?;
                let use_pre = bm_tmp == dsi_bal_mod_idx && ia_tmp == int_adj_idx;
                if use_pre {
                    LiveRecalcContext {
                        real_principal: dsi_principal,
                        interest_to: Some((dsi_cursor, dsi_unpaid_interest, dsi_at_end_deferred_int)),
                        bal_mods_applied: dsi_bal_mod_idx,
                        cur_set_aside: set_aside_cents,
                        future_unpaid_dated_fees: 0,
                        future_opening_int: 0,
                        future_int_credit: 0,
                    }
                } else {
                    LiveRecalcContext {
                        real_principal: p_tmp,
                        interest_to: Some((cur_tmp, ui_tmp, ae_tmp)),
                        bal_mods_applied: bm_tmp,
                        cur_set_aside: set_aside_cents,
                        future_unpaid_dated_fees: 0,
                        future_opening_int: 0,
                        future_int_credit: 0,
                    }
                }
            } else {
                LiveRecalcContext {
                    real_principal: dsi_principal,
                    interest_to: Some((dsi_cursor, dsi_unpaid_interest, dsi_at_end_deferred_int)),
                    bal_mods_applied: dsi_bal_mod_idx,
                    cur_set_aside: set_aside_cents,
                    future_unpaid_dated_fees: 0,
                    future_opening_int: 0,
                    future_int_credit: 0,
                }
            };
            apply_live_recalc_up_to(
                d, false, &mut live_recalc_idx, &mut live_recalc_occurred, &mut active_regular_pmt,
                lr_ctx, &mut bills, &bill_dates, &mut deferred_carried_after,
                &mut next_bill_carried_after, &mut at_end_carried_after,
                &period_anchor_days, &is_io_bill,
            )?;
            if modify_idx < modify_events.len() && modify_events[modify_idx].eff <= d {
                if d >= dsi_cursor {
                    advance_dsi_to(
                        d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                        &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                        &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut dsi_prin_timeline,
                        &mut accrual_lines,
                    )?;
                }
                apply_int_adjs_up_to(d, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest)?;
                if apply_modify_up_to(
                    d, false, &mut modify_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                    Some(&mut dsi_at_end_deferred_int), None,
                    &mut set_aside_cents, &mut total_forgiven_cents, &mut total_capitalized_principal_cents,
                    &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents,
                    &mut active_regular_pmt, &mut bills, &mut bill_dates, &mut deferred_carried_after,
                    &mut next_bill_carried_after, &mut at_end_carried_after,
                    &mut period_anchor_days, &mut is_io_bill, &mut modifications_records,
                    &mut post_last_bill_anchor, &mut active_sm_pair,
                )? {
                    sm_pair_cell.set(active_sm_pair);
                    dsi_stretch_carry = None;
                    dsi_prin_timeline.push((d, dsi_principal));
                }
            }
            if frequency_idx < frequency_events.len() && frequency_events[frequency_idx].eff <= d {
                if d >= dsi_cursor {
                    advance_dsi_to(
                        d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut dsi_at_end_deferred_int,
                        &mut dsi_at_end_released, &mut dsi_cursor, &mut dsi_bal_mod_idx,
                        &mut dsi_wbp_state, &mut dsi_stretch_carry, &bill_dates, &mut dsi_prin_timeline,
                        &mut accrual_lines,
                    )?;
                }
                apply_int_adjs_up_to(d, &mut int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest)?;
                if apply_frequency_up_to(
                    d, false, &mut frequency_idx, dsi_principal, dsi_unpaid_interest, set_aside_cents,
                    &mut active_regular_pmt, &mut bills, &mut bill_dates, &mut deferred_carried_after,
                    &mut next_bill_carried_after, &mut at_end_carried_after,
                    &mut period_anchor_days, &mut is_io_bill,
                    &mut post_last_bill_anchor, &mut active_sm_pair,
                )? {
                    sm_pair_cell.set(active_sm_pair);
                    dsi_stretch_carry = None;
                }
            }
        }

        if let Some(hook) = late_fee_hook {
            flush_late_fee_cutoffs(
                None,
                hook,
                &bills,
                &bill_dates,
                dsi_principal,
                &mut dated_fees,
                false,
            )?;
        }

        let pre_snap_interest_to = (dsi_cursor, dsi_unpaid_interest, dsi_at_end_deferred_int);
        let pre_snap_prin = dsi_principal;
        let pre_snap_bm = dsi_bal_mod_idx;
        let pre_snap_ia = int_adj_idx;
        if let Some((range_through, out_slot)) = payoff_out.as_mut() {
            if held_early_payments_cents == 0 {
                let span = snapshot.days_between(*range_through);
                let mut pr_days = Vec::with_capacity((span + 1) as usize);
                let mut pr_lines = Vec::new();
                let mut pr_tl = dsi_prin_timeline.clone();
                for offset in 0..=span {
                    let d = snapshot.add_days(offset);
                    let mut p = dsi_principal;
                    let mut ui = dsi_unpaid_interest;
                    let mut ae = dsi_at_end_deferred_int;
                    let mut ae_rel = dsi_at_end_released;
                    let mut cur = dsi_cursor;
                    let mut bm = dsi_bal_mod_idx;
                    let mut wbp = dsi_wbp_state.clone();
                    let mut sc = dsi_stretch_carry;
                    if d >= cur {
                        pr_lines.clear();
                        advance_dsi_to(
                            d, &mut p, &mut ui, &mut ae, &mut ae_rel, &mut cur, &mut bm,
                            &mut wbp, &mut sc, &bill_dates, &mut pr_tl, &mut pr_lines,
                        )?;
                    }
                    if ae > 0 {
                        ui = checked_add_i64(ui, ae, "dsiPayoffAtEndInt")?;
                    }
                    let excess_cr = (-ui).max(0).min(p);
                    let eff_i = ui.max(0);
                    let fees_d = sum_unpaid_fees_at(d, &bills, &bill_dates, &dated_fees)?;
                    let po = checked_add_i64(
                        checked_add_i64(p - excess_cr, eff_i, "payoffQuoteCents")?,
                        fees_d,
                        "payoffQuoteCents",
                    )?;
                    pr_days.push(PayoffScheduleDay {
                        date: d.to_iso(),
                        remaining_principal_cents: p,
                        accrued_interest_cents: eff_i,
                        unpaid_fees_cents: fees_d,
                        payoff_quote_cents: po,
                    });
                }
                **out_slot = Some(pr_days);
            }
        }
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
                &mut dsi_prin_timeline,
                &mut accrual_lines,
            )?;
        }
        apply_int_adjs_up_to(
            snapshot,
            &mut int_adj_idx,
            &mut dsi_principal,
            &mut dsi_unpaid_interest,
        )?;
        for (md, amt) in bal_mod_reopens_dsi.borrow_mut().drain(..) {
            if let Some(po_d) = paid_off_date {
                settled_on_any = settled_on_any.or(Some(po_d));
                reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                paid_off_date = None;
                rebuild_reopened_bills_after_payoff(
                    po_d, md, amt, 0, true, false, active_regular_pmt,
                    input.billing_model, input.convention, input.rounding_mode,
                    use_anchor_for_conv, effective_first_anchor,
                    effective_base_rate_m, &rate_overrides_m, &anchor_schedule,
                    &period_anchor_days, &period_freqs_cell.borrow(), active_freq_cell.get(),
                    active_sm_pair, false, &mut bills, &bill_dates,
                    &mut deposit_traces, &mut bill_reopen_due_floor,
                )?;
            }
        }
        refresh_dsi_io_bills(&dsi_prin_timeline, &mut bills, &bill_dates, &is_io_bill, &period_anchor_days)?;
        // Preserve unsplit stretch origin for non-additive THIRTY_360_US PER_PAYMENT projection (#108).
        // Valid only when nothing broke the stretch after the last deposit, or after the start when nothing was paid yet.
        dsi_closing_stretch_origin = (dsi_bal_mod_idx == pre_snap_bm
            && int_adj_idx == pre_snap_ia
            && dsi_at_end_deferred_int == 0
            && dsi_principal > 0
            && dsi_closing_stretch_origin.is_none_or(|(sd, _)| sd == pre_snap_interest_to.0))
        .then_some((pre_snap_interest_to.0, pre_snap_interest_to.1));
        let end_dsi_lr_ctx = if dsi_bal_mod_idx == pre_snap_bm && int_adj_idx == pre_snap_ia {
            LiveRecalcContext {
                real_principal: pre_snap_prin,
                interest_to: Some(pre_snap_interest_to),
                bal_mods_applied: pre_snap_bm,
                cur_set_aside: set_aside_cents,
                future_unpaid_dated_fees: 0,
                future_opening_int: 0,
                future_int_credit: 0,
            }
        } else {
            LiveRecalcContext {
                real_principal: dsi_principal,
                interest_to: Some((dsi_cursor, dsi_unpaid_interest, dsi_at_end_deferred_int)),
                bal_mods_applied: dsi_bal_mod_idx,
                cur_set_aside: set_aside_cents,
                future_unpaid_dated_fees: 0,
                future_opening_int: 0,
                future_int_credit: 0,
            }
        };
        apply_live_recalc_up_to(
            last_bill_date, false, &mut live_recalc_idx, &mut live_recalc_occurred, &mut active_regular_pmt,
            end_dsi_lr_ctx, &mut bills, &bill_dates, &mut deferred_carried_after,
            &mut next_bill_carried_after, &mut at_end_carried_after,
            &period_anchor_days, &is_io_bill,
        )?;
        // Capture closing handoff interest buckets cleanly without double-counting waiting skip interest (#117).
        let mut dsi_cb_unpaid = dsi_unpaid_interest;
        let last_billed_dsi = bill_dates
            .iter()
            .enumerate()
            .rev()
            .find(|(_, &(_, d))| d <= snapshot)
            .map(|(i, _)| i);
        let next_dsi_idx = last_billed_dsi.map_or(0, |i| i + 1);
        let raw_nb_dsi = last_billed_dsi.map_or(opening_next_bill_int, |li| {
            let is_io = |i: usize| is_io_bill.get(i).copied().unwrap_or(false);
            if is_io(li) && is_io(li + 1) {
                io_asks(li, &bills, &is_io_bill).1.max(0)
            } else {
                next_bill_carried_after.get(li).copied().unwrap_or(0)
            }
        });
        if raw_nb_dsi > 0 && bills.get(next_dsi_idx).is_none_or(|b| b.remaining_due_cents > 0) {
            let paid_nb_int = bills.get(next_dsi_idx).map_or(0, |b| b.paid_interest_cents);
            let adj_nb = (raw_nb_dsi - paid_nb_int).max(0);
            let c_nb = adj_nb.min(dsi_cb_unpaid.max(0));
            dsi_cb_unpaid -= c_nb;
            closing_next_bill_int = c_nb;
        }
        if dsi_at_end_deferred_int > 0 {
            closing_at_end_int = dsi_at_end_deferred_int;
            closing_at_end_int_for_snap = dsi_at_end_deferred_int;
            dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, dsi_at_end_deferred_int, "dsiUnpaidInterestCents")?;
        }
        if dsi_principal > 0 || set_aside_cents > 0 {
            paid_off_date = None;
        }
        dsi_closing_unpaid_interest = dsi_cb_unpaid;
        // Issue #76: emit exact rational carry at snapshot (unless a rate transition occurs exactly on snapshot)
        let has_rate_change_on_snapshot = rate_overrides_m.iter().any(|&(d, _)| d == snapshot);
        dsi_closing_carry = if dsi_principal <= 0 || has_rate_change_on_snapshot {
            None
        } else if input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod {
            dsi_wbp_closing_state = Some(dsi_wbp_state.clone());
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
        let mut mob_cap_idx = 0usize;
        let mut mob_sa_idx = 0usize;
        let mut mob_at_end_deferred_int = opening_at_end_int;
        let mut mob_at_end_released = false;
        if opening_next_bill_int > 0 {
            dsi_unpaid_interest = checked_add_i64(
                dsi_unpaid_interest,
                opening_next_bill_int,
                "mobOpeningNextBillInt",
            )?;
        }
        if opening_parsed.as_ref().is_some_and(|po| po.op.payments_left == 0) && mob_at_end_deferred_int > 0 {
            dsi_unpaid_interest = checked_add_i64(
                dsi_unpaid_interest,
                mob_at_end_deferred_int,
                "mobOpeningAtEndInt",
            )?;
            mob_at_end_deferred_int = 0;
            mob_at_end_released = true;
        }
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
            let (has_mid_split, eff_base_for_stub, eff_rates_for_stub) = mob_period_rate_plan(
                &rate_timeline,
                &rate_overrides_m,
                effective_base_rate_m,
                from_d,
                to_d,
                mob_period_by_days,
                None,
            );
            let start_rate_m = eff_base_for_stub;
            let mob_ppy = period_freqs_cell.borrow().last().copied().unwrap_or(active_freq_cell.get()).periods_per_year_u32();
            let whole_month_cap = if !mob_period_by_days && !has_mid_split && cap_whole_period {
                let num = (prin_at_to as i128)
                    .checked_mul(start_rate_m as i128)
                    .ok_or_else(|| "MonthlyOnBalance whole-period cap overflow".to_string())?;
                let den = (mob_ppy as i128) * 1_000_000i128;
                Some(i128_to_i64_checked(
                    round_rational(num, den, input.rounding_mode),
                    "mobWholePeriodCapCents",
                )?)
            } else {
                None
            };
            // Issue #77, #107, #115, #141: Only split across mid-period balance changes marked `split == true`.
            // Include `d == to_d` so a same-day extra/late payment never lowers interest for prior days!
            // After the last due date no whole month follows, so every change counts from its own date.
            let past_last_due = final_due_date_mob.is_some_and(|last| from_d >= last);
            let mid_mods: Vec<(Ymd, i64)> = mod_hist
                .iter()
                .copied()
                .filter(|&(d, a, split)| (split || past_last_due) && a != 0 && d > from_d && d <= to_d)
                .map(|(d, a, _)| (d, a))
                .collect();
            let eff_rates_for_stub: &[(Ymd, i64)] = &eff_rates_for_stub;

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
                    mob_ppy,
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
                        effective_anchor_opt,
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
                    effective_anchor_opt,
                    &anchor_schedule,
                    ppy_u32,
                    lines_mut,
                    Some(note),
                )?;
                total_stub = checked_add_i64(total_stub, acc, "mobPartialStubCents")?;
            }
            Ok(total_stub)
        };

        let mob_sm_cell = std::cell::Cell::new(active_sm_pair);
        let assess_mob_bill = |bi: usize,
                               prin: i64,
                               unpaid_int: &mut i64,
                               at_end_int: &mut i64,
                               at_end_rel: &mut bool,
                               last_assessed: &mut Ymd,
                               mod_hist: &[(Ymd, i64, bool)],
                               b_list: &mut [ServicingBill],
                               bd_list: &[(Ymd, Ymd)],
                               pa_list: &[u8],
                               io_flags: &[bool],
                               lines: &mut Vec<AccrualStretchLine>|
         -> Result<(), String> {
            let due_d = bd_list[bi].1;
            let period_start = *last_assessed;
            let sched_period = b_list[bi].bill_no;
            let is_skipped = skipped_set.borrow().contains(&sched_period);
            let skip_rule = skip_interest_rule_by_period.get(&sched_period).copied();
            if is_skipped && skip_rule == Some(SkipInterestRule::Waived) {
                *last_assessed = due_d;
                return Ok(());
            }
            let mut assessed_mi = 0i64;
            if prin > 0 && due_d > period_start {
                let (has_mid_split, rate_at_start_m, _) = mob_period_rate_plan(
                    &rate_timeline,
                    &rate_overrides_m,
                    effective_base_rate_m,
                    period_start,
                    due_d,
                    mob_period_by_days,
                    None,
                );
                let has_split_bal = mod_hist
                    .iter()
                    .any(|&(d, a, split)| split && a != 0 && d > period_start && d < due_d);
                let anchor_for_period = pa_list
                    .get(bi)
                    .copied()
                    .unwrap_or(effective_first_anchor);
                let period_freq = period_freqs_cell.borrow().get(bi).copied().unwrap_or(active_freq_cell.get());
                let period_ppy = period_freq.periods_per_year_u32();
                let is_whole_standard_period = period_freq.is_whole_period(
                    period_start,
                    due_d,
                    anchor_for_period,
                    mob_sm_cell.get(),
                );

                // Issue #77 & #107: honor `periodLength` independently of `extraPrincipal`, and always split on suspensions!
                let use_by_days =
                    has_mid_split || (mob_period_by_days && !is_whole_standard_period) || has_split_bal;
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
                    let den = (period_ppy as i128) * 1_000_000i128;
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
                assessed_mi = monthly_int;

                if is_skipped && skip_rule == Some(SkipInterestRule::AtEnd) {
                    *at_end_int = checked_add_i64(*at_end_int, monthly_int, "mobAtEndDeferredInt")?;
                } else {
                    *unpaid_int = checked_add_i64(*unpaid_int, monthly_int, "mobUnpaidInterestCents")?;
                }
            }
            // Issue #97 & #131: Update interest-only bill to actual period interest + waiting skip interest - taken off!
            let is_io = io_flags.get(bi).copied().unwrap_or(false);
            if let Some(own) = skipped_month_int.borrow_mut().get_mut(bi).filter(|_| is_io) {
                *own = assessed_mi;
            }
            if !is_skipped && is_io && !io_closed.borrow().contains(&sched_period) {
                let (asked, _) = io_asks(bi, b_list, io_flags);
                let b = &mut b_list[bi];
                b.opening_balance_cents = prin;
                b.closing_balance_cents = prin;
                b.scheduled_interest_cents = asked;
                b.scheduled_principal_cents = 0;
                let td = if input.fees_count_toward_delinquency {
                    checked_add_i64(asked, b.scheduled_fees_cents, "mobIoTotalDue")?
                } else {
                    asked
                };
                b.total_due_cents = td;
                b.remaining_due_cents = (td - b.total_paid_cents).max(0);
            }
            move_io_overpaid(b_list, io_flags, bi);
            *last_assessed = due_d;
            if !*at_end_rel && final_due_date_mob.is_some_and(|fd| due_d >= fd) && *at_end_int > 0 {
                *unpaid_int = checked_add_i64(*unpaid_int, *at_end_int, "mobUnpaidInterestCents")?;
                *at_end_int = 0;
                *at_end_rel = true;
            }
            Ok(())
        };

        let bal_mod_reopens_mob: std::cell::RefCell<Vec<(Ymd, i64)>> = std::cell::RefCell::new(Vec::new());
        let advance_mob_to = |target: Ymd,
                              prin: &mut i64,
                              unpaid_int: &mut i64,
                              at_end_int: &mut i64,
                              at_end_rel: &mut bool,
                              next_bi: &mut usize,
                              last_assessed: &mut Ymd,
                              m_idx: &mut usize,
                              mod_hist: &mut Vec<(Ymd, i64, bool)>,
                              paid_early: &mut bool,
                              b_list: &mut [ServicingBill],
                              bd_list: &[(Ymd, Ymd)],
                              pa_list: &[u8],
                              io_flags: &[bool],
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
                let next_due = if !*paid_early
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
                        if *paid_early && *prin > 0 {
                            // An advance after the payoff reopens the loan; the bills due since the payoff had no balance.
                            *paid_early = false;
                            while *next_bi < bd_list.len() && bd_list[*next_bi].1 <= md {
                                *last_assessed = bd_list[*next_bi].1;
                                *next_bi += 1;
                            }
                            if actual_delta > 0 {
                                bal_mod_reopens_mob.borrow_mut().push((md, actual_delta));
                            }
                        } else if before_p == 0 && actual_delta > 0 {
                            bal_mod_reopens_mob.borrow_mut().push((md, actual_delta));
                        }
                    }
                    (None, Some(_)) => {
                        let bi = *next_bi;
                        *next_bi += 1;
                        assess_mob_bill(bi, *prin, unpaid_int, at_end_int, at_end_rel, last_assessed, mod_hist, b_list, bd_list, pa_list, io_flags, lines)?;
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
                            if (*paid_early || before_p == 0) && actual_delta > 0 && *prin > 0 {
                                *paid_early = false;
                                while *next_bi < bd_list.len() && bd_list[*next_bi].1 <= md {
                                    *last_assessed = bd_list[*next_bi].1;
                                    *next_bi += 1;
                                }
                                bal_mod_reopens_mob.borrow_mut().push((md, actual_delta));
                            }
                        } else {
                            let bi = *next_bi;
                            *next_bi += 1;
                            assess_mob_bill(bi, *prin, unpaid_int, at_end_int, at_end_rel, last_assessed, mod_hist, b_list, bd_list, pa_list, io_flags, lines)?;
                        }
                    }
                }
            }
            Ok(())
        };

        // Issue #50: Advance MOB bills & adjustments up to `fd` BEFORE applying forgiveness,
        // include partial-month stub on charge-off (`f_rem`), and carry full `fi` interest credit forward!
        let apply_mob_forgiveness_up_to = |cutoff: Ymd,
                                           skip_rem_on_cutoff: bool,
                                           f_idx: &mut usize,
                                           a_idx: &mut usize,
                                           prin: &mut i64,
                                           unpaid_int: &mut i64,
                                           at_end_int: &mut i64,
                                           at_end_rel: &mut bool,
                                           sa_cents: &mut i64,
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
                                           io_flags: &[bool],
                                           lines: &mut Vec<AccrualStretchLine>|
         -> Result<(), String> {
            while *f_idx < forgive_events.len()
                && (forgive_events[*f_idx].0 < cutoff
                    || (forgive_events[*f_idx].0 == cutoff
                        && (!skip_rem_on_cutoff || !forgive_events[*f_idx].5)))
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
                    paid_early,
                    b_list,
                    bd_list,
                    pa_list,
                    io_flags,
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
                        checked_add_i64(
                            checked_add_i64(*prin, *sa_cents, "totalForgivenCents")?,
                            (*unpaid_int).max(0),
                            "totalForgivenCents",
                        )?,
                        rem_fees,
                        "totalForgivenCents",
                    )?;
                    *total_forg = checked_add_i64(*total_forg, forg_now, "totalForgivenCents")?;
                    *prin = 0;
                    *sa_cents = 0;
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
                    io_take_off(fd, df_i, true, b_list, bd_list);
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

        // Chronological ADD_TO_PRINCIPAL & SET_ASIDE helper for MOB (#96)
        let apply_mob_cap_and_set_aside_up_to = |cutoff: Ymd,
                                                 strict_before: bool,
                                                 c_idx: &mut usize,
                                                 s_idx: &mut usize,
                                                 a_idx: &mut usize,
                                                 prin: &mut i64,
                                                 unpaid_int: &mut i64,
                                                 at_end_int: &mut i64,
                                                 at_end_rel: &mut bool,
                                                 sa_cents: &mut i64,
                                                 tot_cap_prin: &mut i64,
                                                 tot_sa_prin: &mut i64,
                                                 tot_sa_int: &mut i64,
                                                 next_bi: &mut usize,
                                                 last_assessed: &mut Ymd,
                                                 m_idx: &mut usize,
                                                 mod_hist: &mut Vec<(Ymd, i64, bool)>,
                                                 paid_early: &mut bool,
                                                 df_list: &mut [DatedFeeState],
                                                 b_list: &mut [ServicingBill],
                                                 bd_list: &[(Ymd, Ymd)],
                                                 pa_list: &[u8],
                                                 io_flags: &[bool],
                                                 lines: &mut Vec<AccrualStretchLine>|
         -> Result<(), String> {
            loop {
                let next_c = if *c_idx < add_to_principal_events.len()
                    && (if strict_before {
                        add_to_principal_events[*c_idx].eff < cutoff
                    } else {
                        add_to_principal_events[*c_idx].eff <= cutoff
                    })
                {
                    Some(add_to_principal_events[*c_idx].eff)
                } else {
                    None
                };
                let next_s = if *s_idx < set_aside_events.len()
                    && (if strict_before {
                        set_aside_events[*s_idx].eff < cutoff
                    } else {
                        set_aside_events[*s_idx].eff <= cutoff
                    })
                {
                    Some(set_aside_events[*s_idx].eff)
                } else {
                    None
                };
                match (next_c, next_s) {
                    (None, None) => break,
                    (Some(cd), s_opt) if s_opt.is_none_or(|sd| cd <= sd) => {
                        let ev = add_to_principal_events[*c_idx].clone();
                        *c_idx += 1;
                        advance_mob_to(
                            cd, prin, unpaid_int, at_end_int, at_end_rel, next_bi, last_assessed,
                            m_idx, mod_hist, paid_early, b_list, bd_list, pa_list, io_flags, lines,
                        )?;
                        apply_mob_int_adjs_up_to(cd, a_idx, prin, unpaid_int)?;
                        let mut added_p = 0i64;
                        if let Some(amt) = ev.interest {
                            let avail = (*unpaid_int).max(0);
                            let cap_i = match amt {
                                AddToPrincipalAmount::All => avail,
                                AddToPrincipalAmount::Cents(c) => c.min(avail),
                            };
                            if cap_i > 0 {
                                *unpaid_int -= cap_i;
                                added_p = checked_add_i64(added_p, cap_i, "mobCapInterest")?;
                                // Issue #114: Lower past-due bills' remaining interest FIFO (matches AMORTIZED).
                                let mut rem_cap_b = cap_i;
                                for (b, &(_, due_y)) in b_list.iter_mut().zip(bd_list.iter()) {
                                    if rem_cap_b <= 0 || due_y > cd {
                                        break;
                                    }
                                    let bi_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                                    let take = rem_cap_b.min(bi_rem).min(b.remaining_due_cents);
                                    if take > 0 {
                                        b.scheduled_interest_cents -= take;
                                        b.total_due_cents = (b.total_due_cents - take).max(0);
                                        b.remaining_due_cents = (b.remaining_due_cents - take).max(0);
                                        if b.remaining_due_cents == 0 {
                                            b.days_past_due = 0;
                                            b.status = "PAID".into();
                                        }
                                        *io_taken_off.borrow_mut().entry(b.bill_no).or_insert(0) += take;
                                        rem_cap_b -= take;
                                    }
                                }
                                io_take_off(cd, rem_cap_b, false, b_list, bd_list);
                            }
                        }
                        if let Some(f_amt) = ev.fees {
                            let mut rem_f = match f_amt {
                                AddToPrincipalAmount::All => i64::MAX,
                                AddToPrincipalAmount::Cents(c) => c,
                            };
                            for df in df_list.iter_mut() {
                                if rem_f <= 0 {
                                    break;
                                }
                                if df.effective_date <= cd && df.waived_date.is_none_or(|w| cd < w) {
                                    let u = (df.amount_cents - df.paid_cents).max(0);
                                    let take = rem_f.min(u);
                                    if take > 0 {
                                        df.amount_cents -= take;
                                        rem_f -= take;
                                        added_p = checked_add_i64(added_p, take, "mobCapFees")?;
                                    }
                                }
                            }
                        }
                        if added_p > 0 {
                            *prin = checked_add_i64(*prin, added_p, "mobPrincipalCents")?;
                            *tot_cap_prin = checked_add_i64(*tot_cap_prin, added_p, "totalCapitalizedPrincipal")?;
                            // Issue #114: ADD_TO_PRINCIPAL always takes effect on its exact effective date.
                            mod_hist.push((cd, added_p, true));
                        }
                    }
                    (_, Some(sd)) => {
                        let ev = set_aside_events[*s_idx].clone();
                        *s_idx += 1;
                        advance_mob_to(
                            sd, prin, unpaid_int, at_end_int, at_end_rel, next_bi, last_assessed,
                            m_idx, mod_hist, paid_early, b_list, bd_list, pa_list, io_flags, lines,
                        )?;
                        apply_mob_int_adjs_up_to(sd, a_idx, prin, unpaid_int)?;
                        let sa_p = ev.principal_cents.min(*prin);
                        if sa_p > 0 {
                            *prin -= sa_p;
                            *sa_cents = checked_add_i64(*sa_cents, sa_p, "setAsideCents")?;
                            *tot_sa_prin = checked_add_i64(*tot_sa_prin, sa_p, "totalSetAsideFromPrin")?;
                            // Issue #114: SET_ASIDE always takes effect on its exact effective date.
                            mod_hist.push((sd, -sa_p, true));
                        }
                        let sa_i = ev.interest_cents.min((*unpaid_int).max(0));
                        if sa_i > 0 {
                            *unpaid_int -= sa_i;
                            *sa_cents = checked_add_i64(*sa_cents, sa_i, "setAsideCents")?;
                            *tot_sa_int = checked_add_i64(*tot_sa_int, sa_i, "totalSetAsideFromInt")?;
                            // #132 Choice 2 & #131: Lower missed bills' unpaid interest FIFO (all bill types) and track IO remainder.
                            let mut rem_sa_b = sa_i;
                            for (i, b) in b_list.iter_mut().enumerate() {
                                if rem_sa_b <= 0 || bd_list[i].1 > sd {
                                    break;
                                }
                                let bi_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                                let take = rem_sa_b.min(bi_rem).min(b.remaining_due_cents);
                                if take > 0 {
                                    b.scheduled_interest_cents -= take;
                                    b.total_due_cents = (b.total_due_cents - take).max(0);
                                    b.remaining_due_cents = (b.remaining_due_cents - take).max(0);
                                    if b.remaining_due_cents == 0 {
                                        b.days_past_due = 0;
                                        b.status = "PAID".into();
                                    }
                                    if i >= onboarding_unpaid_count && i < io_end.get() {
                                        *io_taken_off.borrow_mut().entry(b.bill_no).or_insert(0) += take;
                                    }
                                    rem_sa_b -= take;
                                }
                            }
                            io_take_off(sd, rem_sa_b, false, b_list, bd_list);
                        }
                    }
                    (Some(_), None) => unreachable!(),
                }
            }
            Ok(())
        };

        let mut mob_lifecycle_dates: Vec<Ymd> = Vec::new();
        for &(d, _, _, _, _, _) in &forgive_events {
            mob_lifecycle_dates.push(d);
        }
        for ev in &add_to_principal_events {
            mob_lifecycle_dates.push(ev.eff);
        }
        for ev in &set_aside_events {
            mob_lifecycle_dates.push(ev.eff);
        }
        for &(d, _, _) in &re_age_events {
            mob_lifecycle_dates.push(d);
        }
        for b in &live_recalc_batches {
            if b.ev_date <= snapshot {
                mob_lifecycle_dates.push(b.ev_date);
            }
        }
        for mv in &modify_events {
            mob_lifecycle_dates.push(mv.eff);
        }
        for fe in &frequency_events {
            mob_lifecycle_dates.push(fe.eff);
        }
        mob_lifecycle_dates.sort();
        mob_lifecycle_dates.dedup();
        let mut mob_lc_idx = 0usize;

        for (eff, _, dep) in &indexed_deposits {
            // #147: Execute any MOB forward-dated cash refunds / ad-hoc refunds due before this deposit (or linked/matching same-day).
            loop {
                let next_i = (0..forward_refunds.len()).find(|&i| {
                    if processed_fwd_refund[i] {
                        return false;
                    }
                    let rf = &forward_refunds[i];
                    if dep.is_adhoc_refund {
                        rf.eff < *eff || rf.adhoc_dep.is_some_and(|ad| ad.id == dep.id)
                    } else {
                        rf.eff < *eff
                            || (rf.eff == *eff
                                && rf.linked_dep_id.as_deref().is_some_and(|lid| {
                                    deposit_traces
                                        .iter()
                                        .any(|t| t.deposit_id == lid && t.applied_as_of_snapshot)
                                }))
                    }
                });
                let Some(ri) = next_i else { break; };
                processed_fwd_refund[ri] = true;
                let rf_ev = &forward_refunds[ri];
                let ref_d = rf_ev.eff;
                advance_mob_to(
                    ref_d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                    &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                    &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early,
                    &mut bills, &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                )?;
                for (md, amt) in bal_mod_reopens_mob.borrow_mut().drain(..) {
                    if let Some(po_d) = paid_off_date {
                        settled_on_any = settled_on_any.or(Some(po_d));
                        reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                        paid_off_date = None;
                        rebuild_reopened_bills_after_payoff(
                            po_d, md, amt, 0, true, false, active_regular_pmt,
                            input.billing_model, input.convention, input.rounding_mode,
                            use_anchor_for_conv, effective_first_anchor,
                            effective_base_rate_m, &rate_overrides_m, &anchor_schedule,
                            &period_anchor_days, &period_freqs_cell.borrow(), active_freq_cell.get(),
                            active_sm_pair, mob_period_by_days, &mut bills, &bill_dates,
                            &mut deposit_traces, &mut bill_reopen_due_floor,
                        )?;
                    }
                }
                let was_paid_off = mob_paid_off_early
                    || (dsi_principal == 0 && set_aside_cents == 0 && dsi_unpaid_interest <= 0);
                split_bill_lines_like_payments(&mut bills, &mut deposit_traces);
                let (rev_prin, rev_int, _rev_fees) = apply_cash_refund_event(
                    ref_d,
                    &rf_ev.refund,
                    rf_ev.linked_dep_id.as_deref(),
                    rf_ev.adhoc_dep,
                    was_paid_off,
                    dsi_principal,
                    &mut total_refunded_cents,
                    &mut total_overpayment_cents,
                    &mut deposit_traces,
                    &mut bills,
                    &bill_dates,
                    &mut bill_reopen_due_floor,
                    &mut dated_fees,
                )?;
                if rev_prin > 0 || rev_int > 0 {
                    let po_prev = paid_off_date;
                    if was_paid_off && settled_on_any.is_none() {
                        settled_on_any = po_prev.or(Some(ref_d));
                    }
                    if was_paid_off {
                        reopened_on_any = Some(reopened_on_any.map_or(ref_d, |e| e.max(ref_d)));
                        paid_off_date = None;
                        mob_paid_off_early = false;
                        while mob_next_bill_idx < bill_dates.len() && bill_dates[mob_next_bill_idx].1 <= ref_d {
                            mob_last_assessed_date = bill_dates[mob_next_bill_idx].1;
                            mob_next_bill_idx += 1;
                        }
                        // Keep the period's own start date: `mob_bal_mod_history` splits by days so days before `ref_d` accrue $0 (#153).
                    }
                    dsi_principal = checked_add_i64(dsi_principal, rev_prin, "mobRefundPrin")?;
                    dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, rev_int, "mobRefundInt")?;
                    if rev_prin > 0 {
                        // Always split by days so zero interest is charged for days before `ref_d` (#147).
                        mob_bal_mod_history.push((ref_d, rev_prin, true));
                    }
                    if was_paid_off {
                        rebuild_reopened_bills_after_payoff(
                            po_prev.unwrap_or(ref_d), ref_d, rev_prin, rev_int, false,
                            paid_ahead_for_refund(rf_ev.linked_dep_id.as_deref()), active_regular_pmt,
                            input.billing_model, input.convention, input.rounding_mode,
                            use_anchor_for_conv, effective_first_anchor,
                            effective_base_rate_m, &rate_overrides_m, &anchor_schedule,
                            &period_anchor_days, &period_freqs_cell.borrow(), active_freq_cell.get(),
                            active_sm_pair, mob_period_by_days, &mut bills, &bill_dates,
                            &mut deposit_traces, &mut bill_reopen_due_floor,
                        )?;
                    }
                }
            }
            if dep.is_adhoc_refund {
                continue;
            }
            let returned_as_of = deposit_returned_as_of(dep, snapshot, as_known_on)?;
            let mut active_refunds_as_of: Vec<ServicingRefund> = Vec::new();
            let mut refunded_as_of = 0i64;
            for r in &dep.refunds {
                if !event_known_on(&r.entered_date, as_known_on)? {
                    continue;
                }
                if Ymd::parse(&r.effective_date).is_some_and(|d| {
                    d <= snapshot && (r.mode == RefundMode::BackdatedReversal || d <= *eff)
                }) {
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
            if let Some(hook) = late_fee_hook.as_deref_mut() {
                flush_late_fee_cutoffs(
                    Some(*eff),
                    hook,
                    &bills,
                    &bill_dates,
                    dsi_principal,
                    &mut dated_fees,
                    false,
                )?;
            }

            while mob_lc_idx < mob_lifecycle_dates.len() && mob_lifecycle_dates[mob_lc_idx] < *eff {
                let d = mob_lifecycle_dates[mob_lc_idx];
                mob_lc_idx += 1;
                apply_mob_forgiveness_up_to(
                    d, false, &mut mob_forgive_idx, &mut mob_int_adj_idx, &mut dsi_principal,
                    &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int, &mut mob_at_end_released,
                    &mut set_aside_cents, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                    &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut total_forgiven_cents,
                    &mut paid_off_date, &mut mob_paid_off_early, &mut dated_fees, &mut bills,
                    &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                )?;
                apply_mob_cap_and_set_aside_up_to(
                    d, false, &mut mob_cap_idx, &mut mob_sa_idx, &mut mob_int_adj_idx, &mut dsi_principal,
                    &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int, &mut mob_at_end_released,
                    &mut set_aside_cents, &mut total_capitalized_principal_cents,
                    &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents,
                    &mut mob_next_bill_idx, &mut mob_last_assessed_date, &mut dsi_bal_mod_idx,
                    &mut mob_bal_mod_history, &mut mob_paid_off_early, &mut dated_fees, &mut bills,
                    &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                )?;
                apply_re_age_up_to(
                    d, &mut re_age_idx, &mut bills, &mut bill_dates, &mut deferred_carried_after,
                    &mut next_bill_carried_after, &mut at_end_carried_after,
                    &mut period_anchor_days, &mut is_io_bill, &mut warnings, post_last_bill_anchor, active_sm_pair,
                )?;
                let mob_pre_ctx = LiveRecalcContext {
                    real_principal: dsi_principal,
                    interest_to: Some((mob_last_assessed_date, dsi_unpaid_interest, mob_at_end_deferred_int)),
                    bal_mods_applied: dsi_bal_mod_idx,
                    cur_set_aside: set_aside_cents,
                    future_unpaid_dated_fees: 0,
                    future_opening_int: 0,
                    future_int_credit: 0,
                };
                if live_recalc_idx < live_recalc_batches.len()
                    && live_recalc_batches[live_recalc_idx].ev_date <= d
                {
                    let pre_bm = dsi_bal_mod_idx;
                    let pre_ia = mob_int_adj_idx;
                    let pre_ni = mob_next_bill_idx;
                    advance_mob_to(
                        d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                        &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                        &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early,
                        &mut bills, &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                    )?;
                    apply_mob_int_adjs_up_to(d, &mut mob_int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest)?;
                    let use_ctx = if dsi_bal_mod_idx == pre_bm && mob_int_adj_idx == pre_ia && mob_next_bill_idx == pre_ni {
                        mob_pre_ctx
                    } else {
                        LiveRecalcContext {
                            real_principal: dsi_principal,
                            interest_to: Some((mob_last_assessed_date, dsi_unpaid_interest, mob_at_end_deferred_int)),
                            bal_mods_applied: dsi_bal_mod_idx,
                            cur_set_aside: set_aside_cents,
                            future_unpaid_dated_fees: 0,
                            future_opening_int: 0,
                            future_int_credit: 0,
                        }
                    };
                    *principal_moves.borrow_mut() = mob_bal_mod_history
                        .iter()
                        .filter(|m| m.2)
                        .map(|m| (m.0, m.1))
                        .collect();
                    apply_live_recalc_up_to(
                        d, false, &mut live_recalc_idx, &mut live_recalc_occurred, &mut active_regular_pmt,
                        use_ctx, &mut bills, &bill_dates, &mut deferred_carried_after,
                        &mut next_bill_carried_after, &mut at_end_carried_after,
                        &period_anchor_days, &is_io_bill,
                    )?;
                } else {
                    *principal_moves.borrow_mut() = mob_bal_mod_history
                        .iter()
                        .filter(|m| m.2)
                        .map(|m| (m.0, m.1))
                        .collect();
                    apply_live_recalc_up_to(
                        d, false, &mut live_recalc_idx, &mut live_recalc_occurred, &mut active_regular_pmt,
                        mob_pre_ctx, &mut bills, &bill_dates, &mut deferred_carried_after,
                        &mut next_bill_carried_after, &mut at_end_carried_after,
                        &period_anchor_days, &is_io_bill,
                    )?;
                }
                if modify_idx < modify_events.len() && modify_events[modify_idx].eff <= d {
                    advance_mob_to(
                        d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                        &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                        &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early,
                        &mut bills, &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                    )?;
                    apply_mob_int_adjs_up_to(d, &mut mob_int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest)?;
                    if apply_modify_up_to(
                        d, false, &mut modify_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                        Some(&mut mob_at_end_deferred_int), None,
                        &mut set_aside_cents, &mut total_forgiven_cents, &mut total_capitalized_principal_cents,
                        &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents,
                        &mut active_regular_pmt, &mut bills, &mut bill_dates, &mut deferred_carried_after,
                        &mut next_bill_carried_after, &mut at_end_carried_after,
                        &mut period_anchor_days, &mut is_io_bill, &mut modifications_records,
                        &mut post_last_bill_anchor, &mut active_sm_pair,
                    )? {
                        sm_pair_cell.set(active_sm_pair);
                        mob_last_assessed_date = d;
                        mob_next_bill_idx = bill_dates.iter().take_while(|&&(_, bd)| bd <= d).count();
                        mob_sm_cell.set(active_sm_pair);
                    }
                }
                if frequency_idx < frequency_events.len() && frequency_events[frequency_idx].eff <= d {
                    advance_mob_to(
                        d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                        &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                        &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early,
                        &mut bills, &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                    )?;
                    apply_mob_int_adjs_up_to(d, &mut mob_int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest)?;
                    if apply_frequency_up_to(
                        d, false, &mut frequency_idx, dsi_principal, dsi_unpaid_interest, set_aside_cents,
                        &mut active_regular_pmt, &mut bills, &mut bill_dates, &mut deferred_carried_after,
                        &mut next_bill_carried_after, &mut at_end_carried_after,
                        &mut period_anchor_days, &mut is_io_bill,
                        &mut post_last_bill_anchor, &mut active_sm_pair,
                    )? {
                        sm_pair_cell.set(active_sm_pair);
                        mob_last_assessed_date = d;
                        mob_next_bill_idx = bill_dates.iter().take_while(|&&(_, bd)| bd <= d).count();
                        mob_sm_cell.set(active_sm_pair);
                    }
                }
            }
            // Same-day partial FORGIVE (forgiveRemaining: false), ADD_TO_PRINCIPAL and SET_ASIDE come before today's payment (#134).
            apply_mob_forgiveness_up_to(
                *eff, true, &mut mob_forgive_idx, &mut mob_int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                &mut mob_at_end_deferred_int, &mut mob_at_end_released, &mut set_aside_cents,
                &mut mob_next_bill_idx, &mut mob_last_assessed_date, &mut dsi_bal_mod_idx,
                &mut mob_bal_mod_history, &mut total_forgiven_cents, &mut paid_off_date,
                &mut mob_paid_off_early, &mut dated_fees, &mut bills, &bill_dates,
                &period_anchor_days, &is_io_bill, &mut accrual_lines,
            )?;
            // Same-day ADD_TO_PRINCIPAL and SET_ASIDE come before today's payment too (#134).
            apply_mob_cap_and_set_aside_up_to(
                *eff, false, &mut mob_cap_idx, &mut mob_sa_idx, &mut mob_int_adj_idx, &mut dsi_principal,
                &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int, &mut mob_at_end_released,
                &mut set_aside_cents, &mut total_capitalized_principal_cents,
                &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents,
                &mut mob_next_bill_idx, &mut mob_last_assessed_date, &mut dsi_bal_mod_idx,
                &mut mob_bal_mod_history, &mut mob_paid_off_early, &mut dated_fees, &mut bills,
                &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
            )?;
            // Issue #51: Chronological RE_AGE before this payment
            apply_re_age_up_to(
                *eff, &mut re_age_idx, &mut bills, &mut bill_dates, &mut deferred_carried_after,
                &mut next_bill_carried_after, &mut at_end_carried_after,
                &mut period_anchor_days, &mut is_io_bill, &mut warnings, post_last_bill_anchor, active_sm_pair,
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
                &mut mob_paid_off_early,
                &mut bills,
                &bill_dates,
                &period_anchor_days,
                &is_io_bill,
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

            // Issue #49, #56, #74, #141, #142, #149: Always check payment against the day's payoff quote BEFORE early-window/regular logic!
            let dep_excess_to_prin = match dep.excess_to {
                Some(DepositExcessPolicy::Principal) => true,
                Some(DepositExcessPolicy::NextBills) => false,
                None => input.convert_excess_to_principal,
            };
            // The part of this payment that settles what is overdue, when the rest pays the next bill (#149).
            let mut overdue_part = 0i64;
            let mut mob_unused_credit_applied_this_dep = 0i64;
            // After the last due date no bill is left to charge the days since then on, so every payment
            // that can reach interest or principal charges them first (#141, #145 Small #22).
            let mob_after_last_due = mob_next_bill_idx >= bill_dates.len();
            let mob_pays_int_or_prin = active_buckets.iter().any(|b| b == "INTEREST" || b == "PRINCIPAL");
            if (!is_principal_only || (mob_after_last_due && mob_pays_int_or_prin))
                && !mob_paid_off_early
                && dsi_principal > 0
            {
                // The payoff quote leaves out the fee of a bill that is open but not due yet (`preBillDays`); so does a payoff.
                let fees_due_now = sum_unpaid_fees_at(mob_eff, &bills, &bill_dates, &dated_fees)?;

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
                let mob_prin_and_sa = checked_add_i64(dsi_principal, set_aside_cents, "mobPayoffNeed")?;
                let excess_mob_credit = (-quote_int_with_stub).max(0).min(mob_prin_and_sa);
                let full_payoff_needed = checked_add_i64(
                    checked_add_i64(fees_due_now, quote_int_with_stub.max(0), "mobPayoffNeed")?,
                    mob_prin_and_sa - excess_mob_credit,
                    "mobPayoffNeed",
                )?;

                let pays = |part: &str| active_buckets.iter().any(|b| b == part);
                let pays_all = pays("PRINCIPAL")
                    && (pays("INTEREST") || quote_int_with_stub <= 0)
                    && (pays("FEES") || fees_due_now == 0);
                let clears_principal = cash_to_clear_principal(
                    &active_buckets,
                    fees_due_now,
                    dsi_unpaid_interest,
                    checked_add_i64(dsi_principal, set_aside_cents, "mobPayoffNeed")?,
                );
                let mut settled_as_payoff_or_near_payoff = false;
                let mob_reb_eff = if pays_all
                    && input.origination_fee_rebate_method != OriginationFeeRebateMethod::None
                    && input.origination_fee_cents > 0
                {
                    let all_due_y: Vec<Ymd> = bill_dates.iter().map(|&(_, d)| d).collect();
                    calc_origination_fee_rebate(
                        input.origination_fee_rebate_method,
                        input.origination_fee_cents,
                        start,
                        all_due_y.last().copied(),
                        &all_due_y,
                        mob_eff,
                        input.rounding_mode,
                    )?
                    .min(full_payoff_needed)
                } else {
                    0
                };
                if pays_all && net_cash >= full_payoff_needed - mob_reb_eff {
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
                    // Issue #150: Apply remaining negative unpaid interest credit (from interestAdjustments,
                    // FORGIVE, or negative opening) against payoff without discarding it at closing.
                    if dsi_unpaid_interest < 0 {
                        let raw_extra = -dsi_unpaid_interest;
                        let avail_prin_sa =
                            (mob_prin_and_sa - mob_unused_credit_applied_this_dep).max(0);
                        let extra_credit = raw_extra.min(avail_prin_sa);
                        if raw_extra > extra_credit {
                            warnings.push(ServicingWarning {
                                code: "INTEREST_CREDIT_EXCEEDS_BALANCE".into(),
                                id: Some(dep.id.clone()),
                                date: Some(mob_eff.to_iso()),
                                message: format!(
                                    "Unapplied interest credit ({}¢) exceeds remaining principal and set-aside ({}¢) on payoff date {}; {}¢ could not be applied against principal (record a cash refund if due).",
                                    raw_extra,
                                    avail_prin_sa,
                                    mob_eff.to_iso(),
                                    raw_extra - extra_credit
                                ),
                            });
                        }
                        if extra_credit > 0 {
                            unused_interest_credit_cents = checked_add_i64(
                                unused_interest_credit_cents,
                                extra_credit,
                                "unusedInterestCreditCents",
                            )?;
                            mob_unused_credit_applied_this_dep = checked_add_i64(
                                mob_unused_credit_applied_this_dep,
                                extra_credit,
                                "unusedInterestCreditCents",
                            )?;
                        }
                        dsi_unpaid_interest = 0;
                    }
                    if mob_reb_eff > 0 {
                        let max_prin_sa_reb =
                            (dsi_principal + set_aside_cents - mob_unused_credit_applied_this_dep)
                                .max(0);
                        let off_p = mob_reb_eff.min(dsi_principal).min(max_prin_sa_reb);
                        dsi_principal -= off_p;
                        let mut r_left = mob_reb_eff - off_p;
                        let max_sa_reb = (max_prin_sa_reb - off_p).max(0);
                        if r_left > 0 && set_aside_cents > 0 && max_sa_reb > 0 {
                            let off_s = r_left.min(set_aside_cents).min(max_sa_reb);
                            set_aside_cents -= off_s;
                            r_left -= off_s;
                        }
                        if r_left > 0 && dsi_unpaid_interest > 0 {
                            let off_i = r_left.min(dsi_unpaid_interest);
                            dsi_unpaid_interest -= off_i;
                        }
                        settled_origination_fee_rebate_cents = mob_reb_eff;
                    }
                    mob_last_assessed_date = mob_eff;
                    mob_paid_off_early = true;
                    settled_as_payoff_or_near_payoff = true;
                } else if (mob_after_last_due && mob_pays_int_or_prin)
                    || clears_principal.is_some_and(|need| net_cash >= need)
                {
                    // Issue #49 Rule 2 (near-payoff) & #141 (post-maturity): pays all principal (or after last due) ->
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
                // (#145 Small #1: skip early assessment when the payment can't reach interest after fees)
                let int_pos = active_buckets.iter().position(|b| b == "INTEREST");
                let fees_before_int = int_pos.is_some_and(|ip| {
                    active_buckets[..ip].iter().any(|b| b == "FEES")
                });
                let can_reach_interest =
                    int_pos.is_some() && (!fees_before_int || net_cash > fees_due_now);
                if !settled_as_payoff_or_near_payoff && can_reach_interest {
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
                        if dsi_unpaid_interest > 0 || has_unpaid_past_or_current_bill {
                            // Catching up (#149): what is overdue comes first, and the rest pays the next bill.
                            let (mut due, mut due_fees, mut open_fees) = (0i64, 0i64, 0i64);
                            for (b, &(open_ymd, due_ymd)) in bills.iter().zip(bill_dates.iter()) {
                                let fee = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                                if open_ymd <= mob_eff {
                                    open_fees = checked_add_i64(open_fees, fee, "openBillFeesCents")?;
                                }
                                if due_ymd <= mob_eff {
                                    due_fees = checked_add_i64(due_fees, fee, "dueBillFeesCents")?;
                                    due = checked_add_i64(due, (b.remaining_due_cents - fee).max(0), "dueBillsCents")?;
                                }
                            }
                            let pays_fees = active_buckets.iter().any(|b| b == "FEES");
                            let fees_due_now_cu = sum_unpaid_fees_at(mob_eff, &bills, &bill_dates, &dated_fees)?;
                            let fees = if pays_fees { fees_due_now_cu - due_fees + open_fees } else { 0 };
                            let need = cash_to_catch_up(&active_buckets, fees, open_fees, dsi_unpaid_interest, due, input);
                            overdue_part = need.filter(|&n| net_cash > n && !dep_excess_to_prin).unwrap_or(0);
                        } else {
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
                                &mut bills,
                                &bill_dates,
                                &period_anchor_days,
                                &is_io_bill,
                                &mut accrual_lines,
                            )?;
                        }
                    }
                }
            }

            let loan_prin_before = dsi_principal;
            let bill_rem_before: Vec<i64> = bills.iter().map(|b| b.remaining_due_cents).collect();
            let mut remaining = if overdue_part > 0 { overdue_part } else { net_cash };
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
                // Issue #74 & #150: credit refunded unused interest so principal gets full repayment while net cash balances!
                let credit_for_prin = mob_unused_credit_applied_this_dep
                    .min(checked_add_i64(dsi_principal, set_aside_cents, "mobPrinSaCredit")?);
                dep_int = checked_sub_i64(dep_int, credit_for_prin, "depositInterestCreditCents")?;
                remaining = checked_add_i64(remaining, credit_for_prin, "mobPayoffCreditBudget")?;
            }

            for rest in [false, true] {
                if rest {
                    if overdue_part == 0 {
                        break;
                    }
                    remaining = checked_add_i64(remaining, net_cash - overdue_part, "mobRestCents")?;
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
                        &mut bills,
                        &bill_dates,
                        &period_anchor_days,
                        &is_io_bill,
                        &mut accrual_lines,
                    )?;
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
                            for (b, &(open_ymd, due_ymd)) in bills.iter_mut().zip(bill_dates.iter()) {
                                if remaining <= 0 {
                                    break;
                                }
                                if open_ymd > mob_eff || (mob_paid_off_early && due_ymd > mob_eff) {
                                    continue;
                                }
                                let fee_due = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                                let pf = remaining.min(fee_due);
                                if pf > 0 {
                                    remaining -= pf;
                                    b.paid_fees_cents = checked_add_i64(b.paid_fees_cents, pf, "paidFeesCents")?;
                                    b.total_paid_cents = checked_add_i64(b.total_paid_cents, pf, "billTotalPaidCents")?;
                                    b.remaining_due_cents = (b.remaining_due_cents - pf).max(0);
                                    if let Some(last_slice) = b.payments.last_mut().filter(|s| s.deposit_id == dep.id) {
                                        last_slice.allocated_fees_cents =
                                            checked_add_i64(last_slice.allocated_fees_cents, pf, "sliceFeeCents")?;
                                        last_slice.total_cents =
                                            checked_add_i64(last_slice.total_cents, pf, "sliceTotalCents")?;
                                    } else {
                                        b.payments.push(BillPaymentSlice {
                                            deposit_id: dep.id.clone(),
                                            effective_date: mob_eff.to_iso(),
                                            allocated_fees_cents: pf,
                                            allocated_interest_cents: 0,
                                            allocated_principal_cents: 0,
                                            total_cents: pf,
                                        });
                                    }
                                    b.split_payment = b.payments.len() > 1;
                                    dep_fees = checked_add_i64(dep_fees, pf, "depositFeesCents")?;
                                    if !touched.contains(&b.bill_no) {
                                        touched.push(b.bill_no);
                                    }
                                    if let Some(ex) = bill_allocs.iter_mut().find(|a| a.bill_no == b.bill_no) {
                                        ex.allocated_fees_cents =
                                            checked_add_i64(ex.allocated_fees_cents, pf, "baFee")?;
                                        ex.total_cents = checked_add_i64(ex.total_cents, pf, "baTot")?;
                                        ex.bill_remaining_after_cents = b.remaining_due_cents;
                                    } else {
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
                        }
                        "INTEREST" => {
                            let int_owed = dsi_unpaid_interest.max(0);
                            let pi = remaining.min(int_owed);
                            dsi_unpaid_interest -= pi;
                            remaining -= pi;
                            dep_int = checked_add_i64(dep_int, pi, "depositInterestCents")?;
                        }
                        "PRINCIPAL" => {
                            let pp1 = remaining.min(dsi_principal);
                            dsi_principal -= pp1;
                            remaining -= pp1;
                            let pp2 = if remaining > 0 && set_aside_cents > 0 {
                                let s = remaining.min(set_aside_cents);
                                set_aside_cents -= s;
                                remaining -= s;
                                s
                            } else {
                                0
                            };
                            let pp = checked_add_i64(pp1, pp2, "depositPrincipalCents")?;
                            dep_prin = checked_add_i64(dep_prin, pp, "depositPrincipalCents")?;
                            if pp1 > 0 {
                                mob_bal_mod_history.push((mob_eff, -pp1, dep_split_by_days));
                            }
                        }
                        _ => unreachable!("buckets validated upfront"),
                    }
                }
            }
            // `AT_END` interest bears no interest: cash left once principal and set-aside are paid goes to it (#123, #128).
            if !is_principal_only
                && remaining > 0
                && mob_at_end_deferred_int > 0
                && dsi_principal == 0
                && set_aside_cents == 0
                && active_buckets.iter().any(|b| b == "INTEREST")
            {
                let pi_ae = remaining.min(mob_at_end_deferred_int);
                mob_at_end_deferred_int -= pi_ae;
                remaining -= pi_ae;
                dep_int = checked_add_i64(dep_int, pi_ae, "depositInterestCents")?;
            }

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

            let prin_before_int = active_buckets
                .iter()
                .position(|s| s == "PRINCIPAL")
                .is_some_and(|pp| {
                    active_buckets
                        .iter()
                        .position(|s| s == "INTEREST")
                        .is_none_or(|ip| pp < ip)
                });
            let mut int_left = if is_principal_only { 0 } else { dep_int };
            let mut prin_left = if is_principal_only { 0 } else { dep_prin };

            for &bi in &bill_order {
                if bill_budget <= 0 {
                    break;
                }
                let b = &mut bills[bi];
                if b.remaining_due_cents <= 0 {
                    continue;
                }
                let (pi, pp) = if prin_before_int {
                    let f_rem_in_total = if input.fees_count_toward_delinquency {
                        (b.scheduled_fees_cents - b.paid_fees_cents).max(0)
                    } else {
                        0
                    };
                    let cap = bill_budget.min((b.remaining_due_cents - f_rem_in_total).max(0));
                    let pp = cap.min(prin_left);
                    prin_left -= pp;
                    let pi = (cap - pp).min(int_left);
                    int_left -= pi;
                    (pi, pp)
                } else {
                    let cap = bill_budget.min(b.remaining_due_cents);
                    let i_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                    let p_rem = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                    let pi = cap.min(i_rem);
                    let pp = (cap - pi).min(p_rem);
                    (pi, pp)
                };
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
                let _ = credit_dated_fee_gaps(
                    &dep.id,
                    mob_eff,
                    net_cash,
                    if fees_only(dep) { 0 } else { dated_fees_this_dep },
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

            let fees_still_unpaid = sum_unpaid_fees_at(mob_eff, &bills, &bill_dates, &dated_fees)?;
            if dsi_principal == 0
                && set_aside_cents == 0
                && dsi_unpaid_interest <= 0
                && mob_at_end_deferred_int == 0
                && fees_still_unpaid == 0
                && paid_off_date.is_none()
            {
                paid_off_date = Some(mob_eff);
                mob_paid_off_early = true;
                drop_bill_fees_after_payoff(&mut bills, &bill_dates, mob_eff, input.fees_count_toward_delinquency);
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

        // Remaining MOB lifecycle events on or before snapshot in strict phase order (#50, #51, #96, #98, #99)
        // #147: Execute remaining MOB forward-dated cash refunds / ad-hoc refunds on or before snapshot.
        loop {
            let next_i = (0..forward_refunds.len())
                .find(|&i| !processed_fwd_refund[i] && forward_refunds[i].eff <= snapshot);
            let Some(ri) = next_i else { break; };
            processed_fwd_refund[ri] = true;
            let rf_ev = &forward_refunds[ri];
            let ref_d = rf_ev.eff;
            advance_mob_to(
                ref_d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early,
                &mut bills, &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
            )?;
            for (md, amt) in bal_mod_reopens_mob.borrow_mut().drain(..) {
                if let Some(po_d) = paid_off_date {
                    settled_on_any = settled_on_any.or(Some(po_d));
                    reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                    paid_off_date = None;
                    rebuild_reopened_bills_after_payoff(
                        po_d, md, amt, 0, true, false, active_regular_pmt,
                        input.billing_model, input.convention, input.rounding_mode,
                        use_anchor_for_conv, effective_first_anchor,
                        effective_base_rate_m, &rate_overrides_m, &anchor_schedule,
                        &period_anchor_days, &period_freqs_cell.borrow(), active_freq_cell.get(),
                        active_sm_pair, mob_period_by_days, &mut bills, &bill_dates,
                        &mut deposit_traces, &mut bill_reopen_due_floor,
                    )?;
                }
            }
            let was_paid_off = mob_paid_off_early
                || (dsi_principal == 0 && set_aside_cents == 0 && dsi_unpaid_interest <= 0);
            split_bill_lines_like_payments(&mut bills, &mut deposit_traces);
            let (rev_prin, rev_int, _rev_fees) = apply_cash_refund_event(
                ref_d,
                &rf_ev.refund,
                rf_ev.linked_dep_id.as_deref(),
                rf_ev.adhoc_dep,
                was_paid_off,
                dsi_principal,
                &mut total_refunded_cents,
                &mut total_overpayment_cents,
                &mut deposit_traces,
                &mut bills,
                &bill_dates,
                &mut bill_reopen_due_floor,
                &mut dated_fees,
            )?;
            if rev_prin > 0 || rev_int > 0 {
                let po_prev = paid_off_date;
                if was_paid_off && settled_on_any.is_none() {
                    settled_on_any = po_prev.or(Some(ref_d));
                }
                if was_paid_off {
                    reopened_on_any = Some(reopened_on_any.map_or(ref_d, |e| e.max(ref_d)));
                    paid_off_date = None;
                    mob_paid_off_early = false;
                    while mob_next_bill_idx < bill_dates.len() && bill_dates[mob_next_bill_idx].1 <= ref_d {
                        mob_last_assessed_date = bill_dates[mob_next_bill_idx].1;
                        mob_next_bill_idx += 1;
                    }
                    // Keep the period's own start date: `mob_bal_mod_history` splits by days so days before `ref_d` accrue $0 (#153).
                }
                dsi_principal = checked_add_i64(dsi_principal, rev_prin, "mobRefundPrin")?;
                dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, rev_int, "mobRefundInt")?;
                if rev_prin > 0 {
                    // Always split by days so zero interest is charged for days before `ref_d` (#147).
                    mob_bal_mod_history.push((ref_d, rev_prin, true));
                }
                if was_paid_off {
                    rebuild_reopened_bills_after_payoff(
                        po_prev.unwrap_or(ref_d), ref_d, rev_prin, rev_int, false,
                        paid_ahead_for_refund(rf_ev.linked_dep_id.as_deref()), active_regular_pmt,
                        input.billing_model, input.convention, input.rounding_mode,
                        use_anchor_for_conv, effective_first_anchor,
                        effective_base_rate_m, &rate_overrides_m, &anchor_schedule,
                        &period_anchor_days, &period_freqs_cell.borrow(), active_freq_cell.get(),
                        active_sm_pair, mob_period_by_days, &mut bills, &bill_dates,
                        &mut deposit_traces, &mut bill_reopen_due_floor,
                    )?;
                }
            }
        }
        while mob_lc_idx < mob_lifecycle_dates.len() && mob_lifecycle_dates[mob_lc_idx] <= snapshot {
            let d = mob_lifecycle_dates[mob_lc_idx];
            mob_lc_idx += 1;
            apply_mob_forgiveness_up_to(
                d, false, &mut mob_forgive_idx, &mut mob_int_adj_idx, &mut dsi_principal,
                &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int, &mut mob_at_end_released,
                &mut set_aside_cents, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut total_forgiven_cents,
                &mut paid_off_date, &mut mob_paid_off_early, &mut dated_fees, &mut bills,
                &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
            )?;
            apply_mob_cap_and_set_aside_up_to(
                d, false, &mut mob_cap_idx, &mut mob_sa_idx, &mut mob_int_adj_idx, &mut dsi_principal,
                &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int, &mut mob_at_end_released,
                &mut set_aside_cents, &mut total_capitalized_principal_cents,
                &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents,
                &mut mob_next_bill_idx, &mut mob_last_assessed_date, &mut dsi_bal_mod_idx,
                &mut mob_bal_mod_history, &mut mob_paid_off_early, &mut dated_fees, &mut bills,
                &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
            )?;
            apply_re_age_up_to(
                d, &mut re_age_idx, &mut bills, &mut bill_dates, &mut deferred_carried_after,
                &mut next_bill_carried_after, &mut at_end_carried_after,
                &mut period_anchor_days, &mut is_io_bill, &mut warnings, post_last_bill_anchor, active_sm_pair,
            )?;
            let mob_pre_ctx = LiveRecalcContext {
                real_principal: dsi_principal,
                interest_to: Some((mob_last_assessed_date, dsi_unpaid_interest, mob_at_end_deferred_int)),
                bal_mods_applied: dsi_bal_mod_idx,
                cur_set_aside: set_aside_cents,
                future_unpaid_dated_fees: 0,
                future_opening_int: 0,
                future_int_credit: 0,
            };
            if live_recalc_idx < live_recalc_batches.len()
                && live_recalc_batches[live_recalc_idx].ev_date <= d
            {
                let pre_bm = dsi_bal_mod_idx;
                let pre_ia = mob_int_adj_idx;
                let pre_ni = mob_next_bill_idx;
                advance_mob_to(
                    d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                    &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                    &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early,
                    &mut bills, &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                )?;
                apply_mob_int_adjs_up_to(d, &mut mob_int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest)?;
                let use_ctx = if dsi_bal_mod_idx == pre_bm && mob_int_adj_idx == pre_ia && mob_next_bill_idx == pre_ni {
                    mob_pre_ctx
                } else {
                    LiveRecalcContext {
                        real_principal: dsi_principal,
                        interest_to: Some((mob_last_assessed_date, dsi_unpaid_interest, mob_at_end_deferred_int)),
                        bal_mods_applied: dsi_bal_mod_idx,
                        cur_set_aside: set_aside_cents,
                        future_unpaid_dated_fees: 0,
                        future_opening_int: 0,
                        future_int_credit: 0,
                    }
                };
                *principal_moves.borrow_mut() = mob_bal_mod_history
                    .iter()
                    .filter(|m| m.2)
                    .map(|m| (m.0, m.1))
                    .collect();
                apply_live_recalc_up_to(
                    d, false, &mut live_recalc_idx, &mut live_recalc_occurred, &mut active_regular_pmt,
                    use_ctx, &mut bills, &bill_dates, &mut deferred_carried_after,
                    &mut next_bill_carried_after, &mut at_end_carried_after,
                    &period_anchor_days, &is_io_bill,
                )?;
            } else {
                *principal_moves.borrow_mut() = mob_bal_mod_history
                    .iter()
                    .filter(|m| m.2)
                    .map(|m| (m.0, m.1))
                    .collect();
                apply_live_recalc_up_to(
                    d, false, &mut live_recalc_idx, &mut live_recalc_occurred, &mut active_regular_pmt,
                    mob_pre_ctx, &mut bills, &bill_dates, &mut deferred_carried_after,
                    &mut next_bill_carried_after, &mut at_end_carried_after,
                    &period_anchor_days, &is_io_bill,
                )?;
            }
            if modify_idx < modify_events.len() && modify_events[modify_idx].eff <= d {
                advance_mob_to(
                    d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                    &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                    &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early,
                    &mut bills, &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                )?;
                apply_mob_int_adjs_up_to(d, &mut mob_int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest)?;
                if apply_modify_up_to(
                    d, false, &mut modify_idx, &mut dsi_principal, &mut dsi_unpaid_interest,
                    Some(&mut mob_at_end_deferred_int), None,
                    &mut set_aside_cents, &mut total_forgiven_cents, &mut total_capitalized_principal_cents,
                    &mut total_set_aside_from_principal_cents, &mut total_set_aside_from_interest_cents,
                    &mut active_regular_pmt, &mut bills, &mut bill_dates, &mut deferred_carried_after,
                    &mut next_bill_carried_after, &mut at_end_carried_after,
                    &mut period_anchor_days, &mut is_io_bill, &mut modifications_records,
                    &mut post_last_bill_anchor, &mut active_sm_pair,
                )? {
                    sm_pair_cell.set(active_sm_pair);
                    mob_last_assessed_date = d;
                    mob_next_bill_idx = bill_dates.iter().take_while(|&&(_, bd)| bd <= d).count();
                    mob_sm_cell.set(active_sm_pair);
                }
            }
            if frequency_idx < frequency_events.len() && frequency_events[frequency_idx].eff <= d {
                advance_mob_to(
                    d, &mut dsi_principal, &mut dsi_unpaid_interest, &mut mob_at_end_deferred_int,
                    &mut mob_at_end_released, &mut mob_next_bill_idx, &mut mob_last_assessed_date,
                    &mut dsi_bal_mod_idx, &mut mob_bal_mod_history, &mut mob_paid_off_early,
                    &mut bills, &bill_dates, &period_anchor_days, &is_io_bill, &mut accrual_lines,
                )?;
                apply_mob_int_adjs_up_to(d, &mut mob_int_adj_idx, &mut dsi_principal, &mut dsi_unpaid_interest)?;
                if apply_frequency_up_to(
                    d, false, &mut frequency_idx, dsi_principal, dsi_unpaid_interest, set_aside_cents,
                    &mut active_regular_pmt, &mut bills, &mut bill_dates, &mut deferred_carried_after,
                    &mut next_bill_carried_after, &mut at_end_carried_after,
                    &mut period_anchor_days, &mut is_io_bill,
                    &mut post_last_bill_anchor, &mut active_sm_pair,
                )? {
                    sm_pair_cell.set(active_sm_pair);
                    mob_last_assessed_date = d;
                    mob_next_bill_idx = bill_dates.iter().take_while(|&&(_, bd)| bd <= d).count();
                    mob_sm_cell.set(active_sm_pair);
                }
            }
        }

        // Advance remaining due dates and balance modifications up to snapshot
        let mob_pre_snap_ctx = LiveRecalcContext {
            real_principal: dsi_principal,
            interest_to: Some((mob_last_assessed_date, dsi_unpaid_interest, mob_at_end_deferred_int)),
            bal_mods_applied: dsi_bal_mod_idx,
            cur_set_aside: set_aside_cents,
            future_unpaid_dated_fees: 0,
            future_opening_int: 0,
            future_int_credit: 0,
        };
        let mob_pre_bm = dsi_bal_mod_idx;
        let mob_pre_ia = mob_int_adj_idx;
        let mob_pre_ni = mob_next_bill_idx;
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
            &mut mob_paid_off_early,
            &mut bills,
            &bill_dates,
            &period_anchor_days,
            &is_io_bill,
            &mut accrual_lines,
        )?;
        apply_mob_int_adjs_up_to(
            snapshot,
            &mut mob_int_adj_idx,
            &mut dsi_principal,
            &mut dsi_unpaid_interest,
        )?;
        for (md, amt) in bal_mod_reopens_mob.borrow_mut().drain(..) {
            if let Some(po_d) = paid_off_date {
                settled_on_any = settled_on_any.or(Some(po_d));
                reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                paid_off_date = None;
                rebuild_reopened_bills_after_payoff(
                    po_d, md, amt, 0, true, false, active_regular_pmt,
                    input.billing_model, input.convention, input.rounding_mode,
                    use_anchor_for_conv, effective_first_anchor,
                    effective_base_rate_m, &rate_overrides_m, &anchor_schedule,
                    &period_anchor_days, &period_freqs_cell.borrow(), active_freq_cell.get(),
                    active_sm_pair, mob_period_by_days, &mut bills, &bill_dates,
                    &mut deposit_traces, &mut bill_reopen_due_floor,
                )?;
            }
        }
        let mob_end_ctx = if dsi_bal_mod_idx == mob_pre_bm
            && mob_int_adj_idx == mob_pre_ia
            && mob_next_bill_idx == mob_pre_ni
        {
            mob_pre_snap_ctx
        } else {
            LiveRecalcContext {
                real_principal: dsi_principal,
                interest_to: Some((mob_last_assessed_date, dsi_unpaid_interest, mob_at_end_deferred_int)),
                bal_mods_applied: dsi_bal_mod_idx,
                cur_set_aside: set_aside_cents,
                future_unpaid_dated_fees: 0,
                future_opening_int: 0,
                future_int_credit: 0,
            }
        };
        *principal_moves.borrow_mut() = mob_bal_mod_history
            .iter()
            .filter(|m| m.2)
            .map(|m| (m.0, m.1))
            .collect();
        apply_live_recalc_up_to(
            last_bill_date, false, &mut live_recalc_idx, &mut live_recalc_occurred, &mut active_regular_pmt,
            mob_end_ctx, &mut bills, &bill_dates, &mut deferred_carried_after,
            &mut next_bill_carried_after, &mut at_end_carried_after,
            &period_anchor_days, &is_io_bill,
        )?;
        // Issue #97 & #131: Update future unassessed MOB interest-only bills to reflect current principal & IO rules
        if active_io_periods > 0 {
            for bi in mob_next_bill_idx..bills.len() {
                if !is_io_bill.get(bi).copied().unwrap_or(false) {
                    continue;
                }
                let p_start = Ymd::parse(&bills[bi].period_start).unwrap_or(mob_last_assessed_date);
                let p_due = bill_dates[bi].1;
                let p_anc = period_anchor_days.get(bi).copied().unwrap_or(effective_first_anchor);
                let (has_mid_split, r_m, _) = mob_period_rate_plan(
                    &rate_timeline,
                    &rate_overrides_m,
                    effective_base_rate_m,
                    p_start,
                    p_due,
                    mob_period_by_days,
                    None,
                );
                let p_freq = period_freqs_cell.borrow().get(bi).copied().unwrap_or(active_freq_cell.get());
                let is_whole_std = p_freq.is_whole_period(
                    p_start,
                    p_due,
                    p_anc,
                    active_sm_pair,
                );
                let has_split_bal = mob_bal_mod_history
                    .iter()
                    .any(|&(d, a, split)| split && a != 0 && d > p_start && d < p_due);
                let mi = if dsi_principal <= 0 {
                    0
                } else if has_mid_split || (mob_period_by_days && !is_whole_std) || has_split_bal {
                    compute_mob_partial_stub(
                        p_start,
                        p_due,
                        dsi_principal,
                        &mob_bal_mod_history,
                        false,
                        None,
                        "",
                    )?
                } else {
                    let num = (dsi_principal as i128) * (r_m as i128);
                    let den = (ppy_u32 as i128) * 1_000_000i128;
                    i128_to_i64_checked(round_rational(num, den, input.rounding_mode), "mobFutureIoInt")?
                };
                if let Some(own) = skipped_month_int.borrow_mut().get_mut(bi) {
                    *own = mi;
                }
                let no = bills[bi].bill_no;
                if skipped_set.borrow().contains(&no) || io_closed.borrow().contains(&no) {
                    continue;
                }
                let (asked, _) = io_asks(bi, &bills, &is_io_bill);
                let b = &mut bills[bi];
                b.opening_balance_cents = dsi_principal;
                b.closing_balance_cents = dsi_principal;
                b.scheduled_interest_cents = asked;
                b.scheduled_principal_cents = 0;
                let td = if input.fees_count_toward_delinquency {
                    checked_add_i64(asked, b.scheduled_fees_cents, "mobFutureIoTotal")?
                } else {
                    asked
                };
                b.total_due_cents = td;
                b.remaining_due_cents = (td - b.total_paid_cents).max(0);
            }
            move_io_overpaid(&mut bills, &is_io_bill, 0);
        }

        // Capture billed unpaid interest BEFORE adding snapshot partial-month stub (for clean closingSnapshot handoff, #52, #117)
        if let Some(hook) = late_fee_hook {
            flush_late_fee_cutoffs(
                None,
                hook,
                &bills,
                &bill_dates,
                dsi_principal,
                &mut dated_fees,
                false,
            )?;
        }
        if let Some((range_through, out_slot)) = payoff_out.as_mut() {
            if held_early_payments_cents == 0 {
                let span = snapshot.days_between(*range_through);
                let mut pr_days = Vec::with_capacity((span + 1) as usize);
                let mut pr_prin = dsi_principal;
                let mut pr_ui = dsi_unpaid_interest;
                let mut pr_ae = mob_at_end_deferred_int;
                let mut pr_ae_rel = mob_at_end_released;
                let mut pr_next_bi = mob_next_bill_idx;
                let mut pr_last_ass = mob_last_assessed_date;
                let mut pr_bm = dsi_bal_mod_idx;
                let mut pr_mh = mob_bal_mod_history.clone();
                let mut pr_bills = bills.clone();
                let mut pr_paid_early = mob_paid_off_early;
                let saved_smi = skipped_month_int.borrow().clone();
                let mut pr_lines = Vec::new();
                for offset in 0..=span {
                    let d = snapshot.add_days(offset);
                    if !pr_paid_early {
                        pr_lines.clear();
                        advance_mob_to(
                            d, &mut pr_prin, &mut pr_ui, &mut pr_ae, &mut pr_ae_rel,
                            &mut pr_next_bi, &mut pr_last_ass, &mut pr_bm, &mut pr_mh,
                            &mut pr_paid_early, &mut pr_bills, &bill_dates,
                            &period_anchor_days, &is_io_bill, &mut pr_lines,
                        )?;
                    }
                    let mut ui_d = pr_ui;
                    if !pr_paid_early && pr_prin > 0 && d > pr_last_ass {
                        let has_up = pr_next_bi < bill_dates.len() && d < bill_dates[pr_next_bi].1;
                        let stub = compute_mob_partial_stub(
                            pr_last_ass,
                            d,
                            pr_prin,
                            &pr_mh,
                            has_up,
                            None,
                            "",
                        )?;
                        ui_d = checked_add_i64(ui_d, stub, "mobPayoffStubCents")?;
                    }
                    if pr_ae > 0 {
                        ui_d = checked_add_i64(ui_d, pr_ae, "mobPayoffAtEndCents")?;
                    }
                    let excess_cr = (-ui_d).max(0).min(pr_prin);
                    let eff_i = ui_d.max(0);
                    let fees_d = sum_unpaid_fees_at(d, &pr_bills, &bill_dates, &dated_fees)?;
                    let po = checked_add_i64(
                        checked_add_i64(pr_prin - excess_cr, eff_i, "payoffQuoteCents")?,
                        fees_d,
                        "payoffQuoteCents",
                    )?;
                    pr_days.push(PayoffScheduleDay {
                        date: d.to_iso(),
                        remaining_principal_cents: pr_prin,
                        accrued_interest_cents: eff_i,
                        unpaid_fees_cents: fees_d,
                        payoff_quote_cents: po,
                    });
                }
                *skipped_month_int.borrow_mut() = saved_smi;
                **out_slot = Some(pr_days);
            }
        }
        mob_closing_last_assessed = Some(mob_last_assessed_date);
        let mut mob_cb_unpaid = dsi_unpaid_interest;
        let last_billed_mob = bill_dates
            .iter()
            .enumerate()
            .rev()
            .find(|(_, &(_, d))| d <= snapshot)
            .map(|(i, _)| i);
        let next_mob_idx = last_billed_mob.map_or(0, |i| i + 1);
        let raw_nb_mob = last_billed_mob.map_or(opening_next_bill_int, |li| {
            let is_io = |i: usize| is_io_bill.get(i).copied().unwrap_or(false);
            if is_io(li) && is_io(li + 1) {
                io_asks(li, &bills, &is_io_bill).1.max(0)
            } else {
                next_bill_carried_after.get(li).copied().unwrap_or(0)
            }
        });
        if raw_nb_mob > 0 && bills.get(next_mob_idx).is_none_or(|b| b.remaining_due_cents > 0) {
            let paid_nb_int = bills.get(next_mob_idx).map_or(0, |b| b.paid_interest_cents);
            let adj_nb = (raw_nb_mob - paid_nb_int).max(0);
            let c_nb = adj_nb.min(mob_cb_unpaid.max(0));
            mob_cb_unpaid -= c_nb;
            closing_next_bill_int = c_nb;
        }
        mob_closing_billed_unpaid_interest = mob_cb_unpaid;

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
            closing_at_end_int = mob_at_end_deferred_int;
            closing_at_end_int_for_snap = mob_at_end_deferred_int;
            dsi_unpaid_interest = checked_add_i64(dsi_unpaid_interest, mob_at_end_deferred_int, "mobPayoffAtEndCents")?;
        }
        if dsi_principal > 0 || set_aside_cents > 0 {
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
        // Interest pushed out of an AMORTIZED bill when a dated fee takes cash from it (#119.2).
        let mut amort_fee_pushed_int = 0i64;
        // Interest previously paid on an IO bill that moved onto principal (or overflowed) after the IO bill dropped (#119.3).
        let mut amort_io_overpaid_credit = 0i64;
        let mut amort_prin_timeline: Vec<(Ymd, i64)> = vec![(schedule_start, initial_balance)];
        let mut amort_post_near_payoff: Option<(Ymd, i64, i64)> = None;
        // The part of `np_int` that waits for the end of the loan (`AT_END`, #128).
        let mut amort_np_waiting = 0i64;
        // Helper to apply a balance modification to `amort_post_near_payoff`, accruing any existing principal up to `md`.
        let apply_bal_mod_to_amort_np = |md: Ymd,
                                         amt: i64,
                                         post_np: &mut Option<(Ymd, i64, i64)>,
                                         lines: &mut Vec<AccrualStretchLine>|
         -> Result<(), String> {
            if let Some((np_d, np_prin, np_int)) = post_np.as_mut() {
                if md > *np_d && *np_prin > 0 {
                    let (acc, _) = accrue_across_rates_and_anchors(
                        *np_prin,
                        *np_d,
                        md,
                        effective_base_rate_m,
                        &rate_overrides_m,
                        input.convention,
                        input.rounding_mode,
                        Some(effective_first_anchor),
                        &anchor_schedule,
                        ppy_u32,
                        Some(lines),
                        Some("Amortized post-near-payoff accrual"),
                    )?;
                    *np_int = checked_add_i64(*np_int, acc, "amortNpInt")?;
                }
                if md > *np_d {
                    *np_d = md;
                }
                *np_prin = checked_add_i64(*np_prin, amt, "amortNpPrin")?.max(0);
            }
            Ok(())
        };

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
                                         skip_rem_on_cutoff: bool,
                                         f_idx: &mut usize,
                                         a_idx: &mut usize,
                                         running_prin: &mut i64,
                                         total_paid_prin_r: i64,
                                         open_int_rem: &mut i64,
                                         fee_pushed_int: &mut i64,
                                         io_credit: &mut i64,
                                         forg_prin: &mut i64,
                                         forg_int: &mut i64,
                                         sa_cents: &mut i64,
                                         tot_cap_prin: &mut i64,
                                         tot_sa_prin: &mut i64,
                                         int_credit: &mut i64,
                                         tot_forg: &mut i64,
                                         am_paid: &mut bool,
                                         po_date: &mut Option<Ymd>,
                                         post_np: &mut Option<(Ymd, i64, i64)>,
                                         bills_ref: &mut [ServicingBill],
                                         bd_list: &[(Ymd, Ymd)],
                                         dc_list: &[i64],
                                         nb_list: &[i64],
                                         ae_list: &[i64],
                                         df_list: &mut [DatedFeeState]|
         -> Result<(), String> {
            while *f_idx < forgive_events.len()
                && (forgive_events[*f_idx].0 < up_to
                    || (forgive_events[*f_idx].0 == up_to
                        && (!skip_rem_on_cutoff || !forgive_events[*f_idx].5)))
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
                            opening_stub_opt,
                            initial_balance,
                            *open_int_rem,
                            *fee_pushed_int,
                            *io_credit,
                            &bal_mods_as_of_snapshot,
                            total_paid_prin_r,
                            *forg_prin,
                            *sa_cents,
                            *tot_cap_prin,
                            *tot_sa_prin,
                            *int_credit,
                            &principal_moves.borrow(),
                            &amort_refund_moves.borrow(),
                            bills_ref,
                            bd_list,
                            dc_list,
                            nb_list,
                            ae_list,
                            opening_deferred_int_cell.get(),
                            opening_next_bill_int,
                            opening_at_end_int,
                            df_list,
                            effective_base_rate_m,
                            &rate_overrides_m,
                            input.convention,
                            input.rounding_mode,
                            effective_anchor_opt,
                            &anchor_schedule,
                            ppy_u32,
                            &[],
                            &[],
                            None,
                        )?;
                        (q.real_rem_prin, q.total_unpaid_interest, q.payoff_total)
                    };
                    *forg_prin = checked_add_i64(*forg_prin, q_prin, "forgivenPrincipal")?;
                    *forg_int = checked_add_i64(*forg_int, q_int, "forgivenInterest")?;
                    *tot_forg = checked_add_i64(*tot_forg, q_total, "totalForgivenCents")?;
                    *running_prin = 0;
                    *sa_cents = 0;
                    *open_int_rem = 0;
                    *fee_pushed_int = 0;
                    *io_credit = 0;
                    *int_credit = 0;
                    *post_np = Some((fd, 0, 0));
                    for df in df_list.iter_mut() {
                        if df.effective_date <= fd && df.waived_date.is_none_or(|w| fd < w) {
                            df.waived_date = Some(fd);
                        }
                    }
                    drop_bill_fees_after_payoff(bills_ref, bd_list, fd, input.fees_count_toward_delinquency);
                    for (b, &(_, due_y)) in bills_ref.iter_mut().zip(bd_list.iter()) {
                        if due_y <= fd {
                            b.remaining_due_cents = 0;
                            b.days_past_due = 0;
                            b.status = "PAID".into();
                        }
                    }
                    *am_paid = true;
                    *po_date = Some(fd);
                } else {
                    let df_p = fp.min(*running_prin);
                    *running_prin = (*running_prin - df_p).max(0);
                    if df_p > 0 {
                        principal_moves.borrow_mut().push((fd, -df_p));
                    }
                    *forg_prin = checked_add_i64(*forg_prin, df_p, "forgivenPrincipal")?;
                    *forg_int = checked_add_i64(*forg_int, fi, "forgivenInterest")?;
                    if let Some((_, np_prin, np_int)) = post_np.as_mut() {
                        *np_prin = (*np_prin - df_p).max(0);
                        *np_int = checked_sub_i64(*np_int, fi, "amortNpInt")?;
                    } else if fi > 0 {
                        let off_open = fi.min(*open_int_rem);
                        *open_int_rem -= off_open;
                        let off_pushed = (fi - off_open).min(*fee_pushed_int);
                        *fee_pushed_int -= off_pushed;
                        let mut rem_fi = fi - off_open - off_pushed;
                        // An interest-only bill asks for interest only, so a missed one goes down by what is forgiven (#132).
                        let io_len = io_end.get().saturating_sub(onboarding_unpaid_count);
                        for (b, &(_, due_y)) in bills_ref
                            .iter_mut()
                            .zip(bd_list.iter())
                            .skip(onboarding_unpaid_count)
                            .take(io_len)
                        {
                            if rem_fi <= 0 || due_y > fd {
                                break;
                            }
                            let take = rem_fi
                                .min((b.scheduled_interest_cents - b.paid_interest_cents).max(0))
                                .min(b.remaining_due_cents);
                            if take > 0 {
                                b.scheduled_interest_cents -= take;
                                b.total_due_cents -= take;
                                b.remaining_due_cents -= take;
                                if b.remaining_due_cents == 0 {
                                    b.days_past_due = 0;
                                    b.status = "PAID".into();
                                }
                                *io_taken_off.borrow_mut().entry(b.bill_no).or_insert(0) += take;
                                rem_fi -= take;
                            }
                        }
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

        let mut am_cap_idx = 0usize;
        let mut am_sa_idx = 0usize;
        let apply_amort_cap_and_set_aside_up_to = |cutoff: Ymd,
                                                   strict_before: bool,
                                                   c_idx: &mut usize,
                                                   s_idx: &mut usize,
                                                   running_prin: &mut i64,
                                                   open_int_rem: &mut i64,
                                                   fee_pushed_int: &mut i64,
                                                   sa_cents: &mut i64,
                                                   tot_cap_prin: &mut i64,
                                                   tot_sa_prin: &mut i64,
                                                   tot_sa_int: &mut i64,
                                                   b_list: &mut [ServicingBill],
                                                   bd_list: &[(Ymd, Ymd)],
                                                   df_list: &mut [DatedFeeState]|
         -> Result<(), String> {
            while *c_idx < add_to_principal_events.len()
                && (if strict_before {
                    add_to_principal_events[*c_idx].eff < cutoff
                } else {
                    add_to_principal_events[*c_idx].eff <= cutoff
                })
            {
                let ev = add_to_principal_events[*c_idx].clone();
                *c_idx += 1;
                let mut added_p = 0i64;
                if let Some(amt) = ev.interest {
                    let mut rem_i = match amt {
                        AddToPrincipalAmount::All => i64::MAX,
                        AddToPrincipalAmount::Cents(c) => c,
                    };
                    let take_open = rem_i.min((*open_int_rem).max(0));
                    *open_int_rem -= take_open;
                    rem_i -= take_open;
                    let take_pushed = rem_i.min((*fee_pushed_int).max(0));
                    *fee_pushed_int -= take_pushed;
                    rem_i -= take_pushed;
                    added_p = checked_add_i64(added_p, take_open + take_pushed, "amortCapInt")?;
                    for (b, &(_, due_y)) in b_list.iter_mut().zip(bd_list.iter()) {
                        if rem_i <= 0 || due_y > ev.eff {
                            break;
                        }
                        let bi_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
                        let take = rem_i.min(bi_rem);
                        if take > 0 {
                            b.scheduled_interest_cents -= take;
                            b.total_due_cents = (b.total_due_cents - take).max(0);
                            b.remaining_due_cents = (b.remaining_due_cents - take).max(0);
                            if b.remaining_due_cents == 0 {
                                b.days_past_due = 0;
                                b.status = "PAID".into();
                            }
                            *io_taken_off.borrow_mut().entry(b.bill_no).or_insert(0) += take;
                            rem_i -= take;
                            added_p = checked_add_i64(added_p, take, "amortCapInt")?;
                        }
                    }
                }
                if let Some(f_amt) = ev.fees {
                    let mut rem_f = match f_amt {
                        AddToPrincipalAmount::All => i64::MAX,
                        AddToPrincipalAmount::Cents(c) => c,
                    };
                    for df in df_list.iter_mut() {
                        if rem_f <= 0 {
                            break;
                        }
                        if df.effective_date <= ev.eff && df.waived_date.is_none_or(|w| ev.eff < w) {
                            let u = (df.amount_cents - df.paid_cents).max(0);
                            let take = rem_f.min(u);
                            if take > 0 {
                                df.amount_cents -= take;
                                rem_f -= take;
                                added_p = checked_add_i64(added_p, take, "amortCapFees")?;
                            }
                        }
                    }
                }
                if added_p > 0 {
                    *running_prin = checked_add_i64(*running_prin, added_p, "runningLoanPrincipalCents")?;
                    *tot_cap_prin = checked_add_i64(*tot_cap_prin, added_p, "totalCapitalizedPrincipal")?;
                    principal_moves.borrow_mut().push((ev.eff, added_p));
                }
            }
            while *s_idx < set_aside_events.len()
                && (if strict_before {
                    set_aside_events[*s_idx].eff < cutoff
                } else {
                    set_aside_events[*s_idx].eff <= cutoff
                })
            {
                let ev = set_aside_events[*s_idx].clone();
                *s_idx += 1;
                let sa_p = ev.principal_cents.min(*running_prin);
                if sa_p > 0 {
                    *running_prin -= sa_p;
                    principal_moves.borrow_mut().push((ev.eff, -sa_p));
                    *sa_cents = checked_add_i64(*sa_cents, sa_p, "setAsideCents")?;
                    *tot_sa_prin = checked_add_i64(*tot_sa_prin, sa_p, "totalSetAsideFromPrin")?;
                }
                let rem_si = ev.interest_cents;
                if rem_si > 0 {
                    let take_open = rem_si.min((*open_int_rem).max(0));
                    *open_int_rem -= take_open;
                    let take_pushed = (rem_si - take_open).min((*fee_pushed_int).max(0));
                    *fee_pushed_int -= take_pushed;
                    let mut taken_si = take_open + take_pushed;
                    let mut left_si = rem_si - taken_si;
                    // Then the unpaid interest of the bills already due, as in `ADD_TO_PRINCIPAL` (#132).
                    for (i, (b, &(_, due_y))) in b_list.iter_mut().zip(bd_list.iter()).enumerate() {
                        if left_si <= 0 || due_y > ev.eff {
                            break;
                        }
                        let take = left_si
                            .min((b.scheduled_interest_cents - b.paid_interest_cents).max(0))
                            .min(b.remaining_due_cents);
                        if take > 0 {
                            b.scheduled_interest_cents -= take;
                            b.total_due_cents = (b.total_due_cents - take).max(0);
                            b.remaining_due_cents = (b.remaining_due_cents - take).max(0);
                            if b.remaining_due_cents == 0 {
                                b.days_past_due = 0;
                                b.status = "PAID".into();
                            }
                            if i >= onboarding_unpaid_count && i < io_end.get() {
                                *io_taken_off.borrow_mut().entry(b.bill_no).or_insert(0) += take;
                            }
                            left_si -= take;
                            taken_si = checked_add_i64(taken_si, take, "setAsideInt")?;
                        }
                    }
                    *sa_cents = checked_add_i64(*sa_cents, taken_si, "setAsideCents")?;
                    *tot_sa_int = checked_add_i64(*tot_sa_int, taken_si, "totalSetAsideFromInt")?;
                }
            }
            Ok(())
        };

        // Unified chronological lifecycle dates for AMORTIZED (matches DSI & MOB, #114).
        let mut amort_lifecycle_dates: Vec<Ymd> = Vec::new();
        for &(d, _, _, _, _, _) in &forgive_events {
            amort_lifecycle_dates.push(d);
        }
        for &(d, _, _) in &parsed_int_adjs {
            if d <= snapshot {
                amort_lifecycle_dates.push(d);
            }
        }
        for ev in &add_to_principal_events {
            amort_lifecycle_dates.push(ev.eff);
        }
        for ev in &set_aside_events {
            amort_lifecycle_dates.push(ev.eff);
        }
        for &(d, _, _) in &re_age_events {
            amort_lifecycle_dates.push(d);
        }
        for b in &live_recalc_batches {
            if b.ev_date <= snapshot {
                amort_lifecycle_dates.push(b.ev_date);
            }
        }
        for mv in &modify_events {
            amort_lifecycle_dates.push(mv.eff);
        }
        for fe in &frequency_events {
            amort_lifecycle_dates.push(fe.eff);
        }
        amort_lifecycle_dates.sort();
        amort_lifecycle_dates.dedup();
        let mut amort_lc_idx = 0usize;

        for (eff, _, dep) in &indexed_deposits {
            // #147: Execute any AMORTIZED forward-dated cash refunds / ad-hoc refunds due before this deposit (or linked/matching same-day).
            loop {
                let next_i = (0..forward_refunds.len()).find(|&i| {
                    if processed_fwd_refund[i] {
                        return false;
                    }
                    let rf = &forward_refunds[i];
                    if dep.is_adhoc_refund {
                        rf.eff < *eff || rf.adhoc_dep.is_some_and(|ad| ad.id == dep.id)
                    } else {
                        rf.eff < *eff
                            || (rf.eff == *eff
                                && rf.linked_dep_id.as_deref().is_some_and(|lid| {
                                    deposit_traces
                                        .iter()
                                        .any(|t| t.deposit_id == lid && t.applied_as_of_snapshot)
                                }))
                    }
                });
                let Some(ri) = next_i else { break; };
                processed_fwd_refund[ri] = true;
                let rf_ev = &forward_refunds[ri];
                let ref_d = rf_ev.eff;
                let was_paid_off = amort_paid_off
                    || (running_loan_principal == 0 && set_aside_cents == 0 && amort_post_near_payoff.is_some_and(|(_, p, i)| p == 0 && i <= 0));
                let bills_int_before_rf: i64 = bills.iter().map(|b| b.paid_interest_cents).sum();
                let (rev_prin, rev_int, _rev_fees) = apply_cash_refund_event(
                    ref_d,
                    &rf_ev.refund,
                    rf_ev.linked_dep_id.as_deref(),
                    rf_ev.adhoc_dep,
                    was_paid_off,
                    running_loan_principal,
                    &mut total_refunded_cents,
                    &mut total_overpayment_cents,
                    &mut deposit_traces,
                    &mut bills,
                    &bill_dates,
                    &mut bill_reopen_due_floor,
                    &mut dated_fees,
                )?;
                let bills_int_restored = (bills_int_before_rf - bills.iter().map(|b| b.paid_interest_cents).sum::<i64>()).max(0);
                let unbilled_rev_int = (rev_int - bills_int_restored).max(0);
                if rev_prin > 0 || rev_int > 0 {
                    let po_prev = amort_settled_on.or(paid_off_date);
                    if was_paid_off && settled_on_any.is_none() {
                        settled_on_any = po_prev.or(Some(ref_d));
                    }
                    if was_paid_off {
                        reopened_on_any = Some(reopened_on_any.map_or(ref_d, |e| e.max(ref_d)));
                        amort_paid_off = false;
                        paid_off_date = None;
                    }
                    running_loan_principal = checked_add_i64(running_loan_principal, rev_prin, "amortRefundPrin")?;
                    total_paid_prin_running = (total_paid_prin_running - rev_prin).max(0);
                    if rev_prin > 0 {
                        amort_prin_timeline.push((ref_d, running_loan_principal));
                        if was_paid_off {
                            principal_moves.borrow_mut().push((ref_d, rev_prin));
                        } else {
                            amort_refund_moves.borrow_mut().push((ref_d, rev_prin));
                        }
                    }
                    if let Some((np_d, np_p, np_i)) = amort_post_near_payoff {
                        let acc = if ref_d > np_d && np_p > 0 {
                            accrue_across_rates_and_anchors(
                                np_p, np_d, ref_d, effective_base_rate_m, &rate_overrides_m,
                                input.convention, input.rounding_mode, effective_anchor_opt,
                                &anchor_schedule, ppy_u32, None, None,
                            )?.0
                        } else {
                            0
                        };
                        amort_post_near_payoff = Some((
                            ref_d.max(np_d),
                            checked_add_i64(np_p, rev_prin, "amortRefundNpPrin")?,
                            checked_add_i64(checked_add_i64(np_i, acc, "amortRefundNpInt")?, rev_int, "amortRefundNpInt")?,
                        ));
                    } else if unbilled_rev_int > 0 {
                        amort_opening_int_remaining = checked_add_i64(amort_opening_int_remaining, unbilled_rev_int, "amortRefundOpenInt")?;
                    }
                    if was_paid_off {
                        rebuild_reopened_bills_after_payoff(
                            po_prev.unwrap_or(ref_d), ref_d, rev_prin, rev_int, false,
                            paid_ahead_for_refund(rf_ev.linked_dep_id.as_deref()), active_regular_pmt,
                            input.billing_model, input.convention, input.rounding_mode,
                            use_anchor_for_conv, effective_first_anchor,
                            effective_base_rate_m, &rate_overrides_m, &anchor_schedule,
                            &period_anchor_days, &period_freqs_cell.borrow(), active_freq_cell.get(),
                            active_sm_pair, false, &mut bills, &bill_dates,
                            &mut deposit_traces, &mut bill_reopen_due_floor,
                        )?;
                    }
                }
            }
            if dep.is_adhoc_refund {
                continue;
            }
            // Apply any lifecycle events strictly before `eff` in exact phase order (#96, #98, #99, #114)
            if *eff <= snapshot {
                while amort_lc_idx < amort_lifecycle_dates.len() && amort_lifecycle_dates[amort_lc_idx] < *eff {
                    let d = amort_lifecycle_dates[amort_lc_idx];
                    amort_lc_idx += 1;
                    let mut earliest_lc_d: Option<Ymd> = None;
                    while am_mod_idx < bal_mods_as_of_snapshot.len()
                        && bal_mods_as_of_snapshot[am_mod_idx].0 <= d
                    {
                        let (md, amt) = bal_mods_as_of_snapshot[am_mod_idx];
                        am_mod_idx += 1;
                        running_loan_principal =
                            checked_add_i64(running_loan_principal, amt, "runningLoanPrincipalCents")?.max(0);
                        amort_prin_timeline.push((md, running_loan_principal));
                        earliest_lc_d = Some(earliest_lc_d.map_or(md, |e| e.min(md)));
                        apply_bal_mod_to_amort_np(md, amt, &mut amort_post_near_payoff, &mut accrual_lines)?;
                        if amt > 0 && running_loan_principal > 0 {
                            let was_po = amort_paid_off || amort_settled_on.is_some() && running_loan_principal == amt;
                            let po_prev = amort_settled_on.or(paid_off_date);
                            amort_paid_off = false;
                            paid_off_date = None;
                            if was_po {
                                if let Some(sd) = po_prev {
                                    settled_on_any = settled_on_any.or(Some(sd));
                                    reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                                    rebuild_reopened_bills_after_payoff(
                                        sd, md, amt, 0, true, false, active_regular_pmt,
                                        input.billing_model, input.convention, input.rounding_mode,
                                        use_anchor_for_conv, effective_first_anchor,
                                        effective_base_rate_m, &rate_overrides_m, &anchor_schedule,
                                        &period_anchor_days, &period_freqs_cell.borrow(), active_freq_cell.get(),
                                        active_sm_pair, false, &mut bills, &bill_dates,
                                        &mut deposit_traces, &mut bill_reopen_due_floor,
                                    )?;
                                }
                            }
                        }
                    }
                    let prev_p_lc = running_loan_principal;
                    apply_amort_forgive_up_to(
                        d,
                        false,
                        &mut am_forgive_idx,
                        &mut am_int_adj_idx,
                        &mut running_loan_principal,
                        total_paid_prin_running,
                        &mut amort_opening_int_remaining,
                        &mut amort_fee_pushed_int,
                        &mut amort_io_overpaid_credit,
                        &mut amort_forgiven_prin,
                        &mut amort_forgiven_int,
                        &mut set_aside_cents,
                        &mut total_capitalized_principal_cents,
                        &mut total_set_aside_from_principal_cents,
                        &mut amort_unapplied_int_credit,
                        &mut total_forgiven_cents,
                        &mut amort_paid_off,
                        &mut paid_off_date,
                        &mut amort_post_near_payoff,
                        &mut bills,
                        &bill_dates,
                        &deferred_carried_after,
                        &next_bill_carried_after,
                        &at_end_carried_after,
                        &mut dated_fees,
                    )?;
                    if amort_paid_off && amort_settled_on.is_none() {
                        amort_settled_on = paid_off_date;
                    }
                    apply_amort_int_adjs_up_to(
                        d,
                        &mut am_int_adj_idx,
                        &mut amort_opening_int_remaining,
                        &mut amort_unapplied_int_credit,
                        &mut running_loan_principal,
                        &mut amort_post_near_payoff,
                    )?;
                    apply_amort_cap_and_set_aside_up_to(
                        d,
                        false,
                        &mut am_cap_idx,
                        &mut am_sa_idx,
                        &mut running_loan_principal,
                        &mut amort_opening_int_remaining,
                        &mut amort_fee_pushed_int,
                        &mut set_aside_cents,
                        &mut total_capitalized_principal_cents,
                        &mut total_set_aside_from_principal_cents,
                        &mut total_set_aside_from_interest_cents,
                        &mut bills,
                        &bill_dates,
                        &mut dated_fees,
                    )?;
                    if running_loan_principal != prev_p_lc {
                        amort_prin_timeline.push((d, running_loan_principal));
                        earliest_lc_d = Some(earliest_lc_d.map_or(d, |e| e.min(d)));
                    }
                    if let Some(cd) = earliest_lc_d {
                        let reclass_lc = refresh_io_bills(
                            &amort_prin_timeline,
                            Some(cd),
                            true,
                            &mut bills,
                            &bill_dates,
                            &mut deferred_carried_after,
                            &mut next_bill_carried_after,
                            &mut at_end_carried_after,
                            &is_io_bill,
                            &period_anchor_days,
                        )?;
                        if reclass_lc > 0 {
                            let off_fp = reclass_lc.min(amort_fee_pushed_int);
                            amort_fee_pushed_int -= off_fp;
                            amort_io_overpaid_credit = checked_add_i64(
                                amort_io_overpaid_credit,
                                reclass_lc - off_fp,
                                "amortIoCredit",
                            )?;
                        }
                    }
                    apply_re_age_up_to(
                        d,
                        &mut re_age_idx,
                        &mut bills,
                        &mut bill_dates,
                        &mut deferred_carried_after,
                        &mut next_bill_carried_after,
                        &mut at_end_carried_after,
                        &mut period_anchor_days,
                        &mut is_io_bill,
                        &mut warnings,
                        post_last_bill_anchor,
                        active_sm_pair,
                    )?;
                    if !amort_paid_off && amort_post_near_payoff.is_none() {
                        apply_live_recalc_up_to(
                            d,
                            false,
                            &mut live_recalc_idx,
                            &mut live_recalc_occurred,
                            &mut active_regular_pmt,
                            LiveRecalcContext {
                                real_principal: running_loan_principal,
                                interest_to: None,
                                bal_mods_applied: am_mod_idx,
                                cur_set_aside: set_aside_cents,
                                future_unpaid_dated_fees: 0,
                                future_opening_int: 0,
                                future_int_credit: 0,
                            },
                            &mut bills,
                            &bill_dates,
                            &mut deferred_carried_after,
                            &mut next_bill_carried_after,
                            &mut at_end_carried_after,
                            &period_anchor_days,
                            &is_io_bill,
                        )?;
                    }
                    if modify_idx < modify_events.len()
                        && modify_events[modify_idx].eff <= d
                        && amort_fee_pushed_int > 0
                    {
                        amort_opening_int_remaining = checked_add_i64(
                            amort_opening_int_remaining,
                            amort_fee_pushed_int,
                            "modifyFeePushedInt",
                        )?;
                        amort_fee_pushed_int = 0;
                    }
                    apply_modify_up_to(
                        d,
                        false,
                        &mut modify_idx,
                        &mut running_loan_principal,
                        &mut amort_opening_int_remaining,
                        None,
                        Some(&mut opening_deferred_int),
                        &mut set_aside_cents,
                        &mut total_forgiven_cents,
                        &mut total_capitalized_principal_cents,
                        &mut total_set_aside_from_principal_cents,
                        &mut total_set_aside_from_interest_cents,
                        &mut active_regular_pmt,
                        &mut bills,
                        &mut bill_dates,
                        &mut deferred_carried_after,
                        &mut next_bill_carried_after,
                        &mut at_end_carried_after,
                        &mut period_anchor_days,
                        &mut is_io_bill,
                        &mut modifications_records,
                        &mut post_last_bill_anchor,
                        &mut active_sm_pair,
                    )?;
                    opening_deferred_int_cell.set(opening_deferred_int);
                    sm_pair_cell.set(active_sm_pair);
                    if apply_frequency_up_to(
                        d,
                        false,
                        &mut frequency_idx,
                        running_loan_principal,
                        amort_opening_int_remaining,
                        set_aside_cents,
                        &mut active_regular_pmt,
                        &mut bills,
                        &mut bill_dates,
                        &mut deferred_carried_after,
                        &mut next_bill_carried_after,
                        &mut at_end_carried_after,
                        &mut period_anchor_days,
                        &mut is_io_bill,
                        &mut post_last_bill_anchor,
                        &mut active_sm_pair,
                    )? {
                        sm_pair_cell.set(active_sm_pair);
                    }
                }
            }
            let returned_as_of = deposit_returned_as_of(dep, snapshot, as_known_on)?;
            let mut active_refunds_as_of: Vec<ServicingRefund> = Vec::new();
            let mut refunded_as_of = 0i64;
            for r in &dep.refunds {
                if !event_known_on(&r.entered_date, as_known_on)? {
                    continue;
                }
                if Ymd::parse(&r.effective_date).is_some_and(|d| {
                    d <= snapshot && (r.mode == RefundMode::BackdatedReversal || d <= *eff)
                }) {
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
                let mut earliest_bm_date: Option<Ymd> = None;
                while am_mod_idx < bal_mods_as_of_snapshot.len() && bal_mods_as_of_snapshot[am_mod_idx].0 <= *eff {
                    let (md, amt) = bal_mods_as_of_snapshot[am_mod_idx];
                    am_mod_idx += 1;
                    running_loan_principal = checked_add_i64(running_loan_principal, amt, "runningLoanPrincipalCents")?.max(0);
                    amort_prin_timeline.push((md, running_loan_principal));
                    earliest_bm_date = Some(earliest_bm_date.map_or(md, |e| e.min(md)));
                    apply_bal_mod_to_amort_np(md, amt, &mut amort_post_near_payoff, &mut accrual_lines)?;
                    if amt > 0 && running_loan_principal > 0 {
                        let was_po = amort_paid_off || amort_settled_on.is_some() && running_loan_principal == amt;
                        let po_prev = amort_settled_on.or(paid_off_date);
                        amort_paid_off = false;
                        paid_off_date = None;
                        if was_po {
                            if let Some(sd) = po_prev {
                                settled_on_any = settled_on_any.or(Some(sd));
                                reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                                rebuild_reopened_bills_after_payoff(
                                    sd, md, amt, 0, true, false, active_regular_pmt,
                                    input.billing_model, input.convention, input.rounding_mode,
                                    use_anchor_for_conv, effective_first_anchor,
                                    effective_base_rate_m, &rate_overrides_m, &anchor_schedule,
                                    &period_anchor_days, &period_freqs_cell.borrow(), active_freq_cell.get(),
                                    active_sm_pair, false, &mut bills, &bill_dates,
                                    &mut deposit_traces, &mut bill_reopen_due_floor,
                                )?;
                            }
                        }
                    }
                }
                if let Some(bm_d) = earliest_bm_date {
                    let reclass_bm = refresh_io_bills(
                        &amort_prin_timeline,
                        Some(bm_d),
                        true,
                        &mut bills,
                        &bill_dates,
                        &mut deferred_carried_after,
                        &mut next_bill_carried_after,
                        &mut at_end_carried_after,
                        &is_io_bill,
                        &period_anchor_days,
                    )?;
                    if reclass_bm > 0 {
                        let off_fp = reclass_bm.min(amort_fee_pushed_int);
                        amort_fee_pushed_int -= off_fp;
                        amort_io_overpaid_credit = checked_add_i64(
                            amort_io_overpaid_credit,
                            reclass_bm - off_fp,
                            "amortIoCredit",
                        )?;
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
            if let Some(hook) = late_fee_hook.as_deref_mut() {
                flush_late_fee_cutoffs(
                    Some(*eff),
                    hook,
                    &bills,
                    &bill_dates,
                    running_loan_principal,
                    &mut dated_fees,
                    true,
                )?;
            }

            // Same-day partial FORGIVE (forgiveRemaining: false), ADD_TO_PRINCIPAL, SET_ASIDE and RE_AGE come before today's payment (#134).
            let prin_before_changes = running_loan_principal;
            apply_amort_forgive_up_to(
                *eff,
                true,
                &mut am_forgive_idx,
                &mut am_int_adj_idx,
                &mut running_loan_principal,
                total_paid_prin_running,
                &mut amort_opening_int_remaining,
                &mut amort_fee_pushed_int,
                &mut amort_io_overpaid_credit,
                &mut amort_forgiven_prin,
                &mut amort_forgiven_int,
                &mut set_aside_cents,
                &mut total_capitalized_principal_cents,
                &mut total_set_aside_from_principal_cents,
                &mut amort_unapplied_int_credit,
                &mut total_forgiven_cents,
                &mut amort_paid_off,
                &mut paid_off_date,
                &mut amort_post_near_payoff,
                &mut bills,
                &bill_dates,
                &deferred_carried_after,
                &next_bill_carried_after,
                &at_end_carried_after,
                &mut dated_fees,
            )?;
            if amort_paid_off && amort_settled_on.is_none() {
                amort_settled_on = paid_off_date;
            }
            apply_amort_cap_and_set_aside_up_to(
                *eff,
                false,
                &mut am_cap_idx,
                &mut am_sa_idx,
                &mut running_loan_principal,
                &mut amort_opening_int_remaining,
                &mut amort_fee_pushed_int,
                &mut set_aside_cents,
                &mut total_capitalized_principal_cents,
                &mut total_set_aside_from_principal_cents,
                &mut total_set_aside_from_interest_cents,
                &mut bills,
                &bill_dates,
                &mut dated_fees,
            )?;
            if running_loan_principal != prin_before_changes {
                amort_prin_timeline.push((*eff, running_loan_principal));
                let reclass_sd = refresh_io_bills(
                    &amort_prin_timeline,
                    Some(*eff),
                    true,
                    &mut bills,
                    &bill_dates,
                    &mut deferred_carried_after,
                    &mut next_bill_carried_after,
                    &mut at_end_carried_after,
                    &is_io_bill,
                    &period_anchor_days,
                )?;
                if reclass_sd > 0 {
                    let off_fp = reclass_sd.min(amort_fee_pushed_int);
                    amort_fee_pushed_int -= off_fp;
                    amort_io_overpaid_credit =
                        checked_add_i64(amort_io_overpaid_credit, reclass_sd - off_fp, "amortIoCredit")?;
                }
            }
            apply_re_age_up_to(
                *eff,
                &mut re_age_idx,
                &mut bills,
                &mut bill_dates,
                &mut deferred_carried_after,
                &mut next_bill_carried_after,
                &mut at_end_carried_after,
                &mut period_anchor_days,
                &mut is_io_bill,
                &mut warnings,
                post_last_bill_anchor,
                active_sm_pair,
            )?;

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

            // Issue #150 (CALCULATION_SPEC steps 5 & 6): dated interestAdjustments apply BEFORE same-day deposits in AMORTIZED too.
            let prin_before_ia = running_loan_principal;
            apply_amort_int_adjs_up_to(
                *eff,
                &mut am_int_adj_idx,
                &mut amort_opening_int_remaining,
                &mut amort_unapplied_int_credit,
                &mut running_loan_principal,
                &mut amort_post_near_payoff,
            )?;
            if running_loan_principal != prin_before_ia {
                amort_prin_timeline.push((*eff, running_loan_principal));
                let reclass_ia = refresh_io_bills(
                    &amort_prin_timeline,
                    Some(*eff),
                    true,
                    &mut bills,
                    &bill_dates,
                    &mut deferred_carried_after,
                    &mut next_bill_carried_after,
                    &mut at_end_carried_after,
                    &is_io_bill,
                    &period_anchor_days,
                )?;
                if reclass_ia > 0 {
                    let off_fp = reclass_ia.min(amort_fee_pushed_int);
                    amort_fee_pushed_int -= off_fp;
                    amort_io_overpaid_credit =
                        checked_add_i64(amort_io_overpaid_credit, reclass_ia - off_fp, "amortIoCredit")?;
                }
            }

            // Issue #135: Reopen a settled AMORTIZED loan when a later dated fee, interest adjustment, or advance arrives.
            if amort_paid_off
                && (sum_unpaid_fees_at(*eff, &bills, &bill_dates, &dated_fees)? > 0
                    || amort_post_near_payoff.is_some_and(|(_, p, i)| p > 0 || i > 0))
            {
                amort_paid_off = false;
                paid_off_date = None;
            }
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
                let mut touched: Vec<u32> = Vec::new();
                let mut bill_allocs: Vec<DepositBillAllocation> = Vec::new();
                // Issue #150: Apply negative post-near-payoff interest credit on closing payoff.
                if !is_principal_only && (np_prin > 0 || set_aside_cents > 0) && np_int < 0 {
                    let np_fees = sum_unpaid_fees_at(*eff, &bills, &bill_dates, &dated_fees)?;
                    let np_prin_sa = checked_add_i64(np_prin, set_aside_cents, "amortNpPayoffNeed")?;
                    let raw_cr = -np_int;
                    let applied_cr = raw_cr.min(np_prin_sa);
                    let np_payoff_need = checked_add_i64(np_fees, np_prin_sa - applied_cr, "amortNpPayoffNeed")?;
                    let pays_all_np = active_buckets.iter().any(|b| b == "PRINCIPAL")
                        && (active_buckets.iter().any(|b| b == "FEES") || np_fees == 0);
                    if pays_all_np && net_cash >= np_payoff_need {
                        if raw_cr > applied_cr {
                            warnings.push(ServicingWarning {
                                code: "INTEREST_CREDIT_EXCEEDS_BALANCE".into(),
                                id: Some(dep.id.clone()),
                                date: Some(eff.to_iso()),
                                message: format!(
                                    "Unapplied interest credit ({}¢) exceeds remaining principal and set-aside ({}¢) on payoff date {}; {}¢ could not be applied against principal (record a cash refund if due).",
                                    raw_cr,
                                    np_prin_sa,
                                    eff.to_iso(),
                                    raw_cr - applied_cr
                                ),
                            });
                        }
                        if applied_cr > 0 {
                            unused_interest_credit_cents = checked_add_i64(
                                unused_interest_credit_cents,
                                applied_cr,
                                "unusedInterestCreditCents",
                            )?;
                            dep_int = checked_sub_i64(dep_int, applied_cr, "depositInterestCreditCents")?;
                            remaining = checked_add_i64(remaining, applied_cr, "amortNpCreditBudget")?;
                        }
                        np_int = 0;
                    }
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
                                        if let Some(ls) = b.payments.last_mut().filter(|s| s.deposit_id == dep.id) {
                                            ls.allocated_fees_cents = checked_add_i64(ls.allocated_fees_cents, pf, "sliceFeeCents")?;
                                            ls.total_cents = checked_add_i64(ls.total_cents, pf, "sliceTotalCents")?;
                                        } else {
                                            b.payments.push(BillPaymentSlice {
                                                deposit_id: dep.id.clone(),
                                                effective_date: eff.to_iso(),
                                                allocated_fees_cents: pf,
                                                allocated_interest_cents: 0,
                                                allocated_principal_cents: 0,
                                                total_cents: pf,
                                            });
                                        }
                                        b.split_payment = b.payments.len() > 1;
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
                        }
                        "INTEREST" => {
                            let pi = remaining.min((np_int - amort_np_waiting).max(0));
                            np_int -= pi;
                            remaining -= pi;
                            dep_int = checked_add_i64(dep_int, pi, "depositInterestCents")?;
                        }
                        "PRINCIPAL" => {
                            let pp = remaining.min(np_prin);
                            np_prin -= pp;
                            let aside = (remaining - pp).min(set_aside_cents);
                            set_aside_cents -= aside;
                            remaining -= pp + aside;
                            dep_prin = checked_add_i64(dep_prin, pp + aside, "depositPrincipalCents")?;
                        }
                        _ => {}
                    }
                }
                if !is_principal_only
                    && remaining > 0
                    && np_prin == 0
                    && set_aside_cents == 0
                    && amort_np_waiting > 0
                    && active_buckets.iter().any(|b| b == "INTEREST")
                {
                    let pe = remaining.min(amort_np_waiting.min(np_int.max(0)));
                    amort_np_waiting -= pe;
                    np_int -= pe;
                    remaining -= pe;
                    dep_int = checked_add_i64(dep_int, pe, "depositInterestCents")?;
                }
                total_paid_prin_running =
                    checked_add_i64(total_paid_prin_running, dep_prin, "totalPaidPrincipalCents")?;
                running_loan_principal = np_prin;
                if dep_prin > 0 {
                    amort_prin_timeline.push((*eff, running_loan_principal));
                }
                total_overpayment_cents =
                    checked_add_i64(total_overpayment_cents, remaining, "unallocatedOverpaymentCents")?;
                let fees_left = sum_unpaid_fees_at(*eff, &bills, &bill_dates, &dated_fees)?;
                if np_prin == 0 && set_aside_cents == 0 && np_int <= 0 && fees_left == 0 {
                    amort_paid_off = true;
                    paid_off_date = Some(*eff);
                    amort_settled_on = Some(*eff);
                    amort_closing_deposits.push(dep.id.clone());
                    amort_post_near_payoff = Some((*eff, 0, 0));
                    amort_np_waiting = 0;
                    drop_bill_fees_after_payoff(&mut bills, &bill_dates, *eff, input.fees_count_toward_delinquency);
                    for (b, &(_, due_y)) in bills.iter_mut().zip(bill_dates.iter()) {
                        if due_y <= *eff {
                            b.remaining_due_cents = 0;
                            b.days_past_due = 0;
                            b.status = "PAID".into();
                        }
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
                    bills_touched: touched,
                    bill_allocations: bill_allocs,
                    refunds: active_refunds_as_of,
                    active: dep.active && !returned_as_of,
                    applied_as_of_snapshot: true,
                    held_until_due_date: None,
                });
                continue;
            }

            // Issue #30, #49, #80: Check payment-date payoff quote BEFORE spreading over future bills!
            let payoff_on_eff = compute_amortized_payoff_as_of(
                *eff,
                schedule_start,
                opening_charged_through,
                opening_stub_opt,
                initial_balance,
                amort_opening_int_remaining,
                amort_fee_pushed_int,
                amort_io_overpaid_credit,
                &bal_mods_as_of_snapshot,
                total_paid_prin_running,
                amort_forgiven_prin,
                set_aside_cents,
                total_capitalized_principal_cents,
                total_set_aside_from_principal_cents,
                amort_unapplied_int_credit,
                &principal_moves.borrow(),
                &amort_refund_moves.borrow(),
                &bills,
                &bill_dates,
                &deferred_carried_after,
                &next_bill_carried_after,
                &at_end_carried_after,
                opening_deferred_int,
                opening_next_bill_int,
                opening_at_end_int,
                &dated_fees,
                effective_base_rate_m,
                &rate_overrides_m,
                input.convention,
                input.rounding_mode,
                effective_anchor_opt,
                &anchor_schedule,
                ppy_u32,
                &is_io_bill,
                &amort_prin_timeline,
                None,
            )?;

            // A payment kept to some parts by `applyTo` pays the loan off only when nothing else is owed (#142).
            let fees_owed = sum_unpaid_fees_at(*eff, &bills, &bill_dates, &dated_fees)?;
            let pays = |part: &str| active_buckets.iter().any(|b| b == part);
            let pays_all = pays("PRINCIPAL")
                && (pays("INTEREST") || payoff_on_eff.total_unpaid_interest <= 0)
                && (pays("FEES") || fees_owed == 0);
            let amort_reb_eff = if !is_principal_only
                && pays_all
                && payoff_on_eff.payoff_total > 0
                && input.origination_fee_rebate_method != OriginationFeeRebateMethod::None
                && input.origination_fee_cents > 0
            {
                let all_due_y: Vec<Ymd> = bill_dates.iter().map(|&(_, d)| d).collect();
                calc_origination_fee_rebate(
                    input.origination_fee_rebate_method,
                    input.origination_fee_cents,
                    start,
                    all_due_y.last().copied(),
                    &all_due_y,
                    *eff,
                    input.rounding_mode,
                )?
                .min(payoff_on_eff.payoff_total)
            } else {
                0
            };
            if !is_principal_only
                && pays_all
                && payoff_on_eff.payoff_total > 0
                && net_cash >= payoff_on_eff.payoff_total - amort_reb_eff
            {
                // Settle early payoff cleanly ON `eff`: record exact quote fees, quote interest (net of unearned credit #80), and full remaining principal + set-aside!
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
                let dep_int = checked_sub_i64(
                    checked_sub_i64(
                        payoff_on_eff.total_unpaid_interest,
                        payoff_on_eff.unearned_interest_paid,
                        "amortPayoffInterestCents",
                    )?,
                    payoff_on_eff.excess_int_credit,
                    "amortPayoffInterestCents",
                )?;
                if payoff_on_eff.unabsorbable_int_credit > 0 {
                    warnings.push(ServicingWarning {
                        code: "INTEREST_CREDIT_EXCEEDS_BALANCE".into(),
                        id: Some(dep.id.clone()),
                        date: Some(eff.to_iso()),
                        message: format!(
                            "Unapplied interest credit ({}¢) exceeds remaining principal and set-aside on payoff date {}; {}¢ could not be applied against principal (record a cash refund if due).",
                            payoff_on_eff.excess_int_credit + payoff_on_eff.unabsorbable_int_credit,
                            eff.to_iso(),
                            payoff_on_eff.unabsorbable_int_credit
                        ),
                    });
                }
                if payoff_on_eff.excess_int_credit > 0 {
                    unused_interest_credit_cents = checked_add_i64(
                        unused_interest_credit_cents,
                        payoff_on_eff.excess_int_credit,
                        "unusedInterestCreditCents",
                    )?;
                }
                let dep_prin_gross = checked_add_i64(
                    payoff_on_eff.real_rem_prin,
                    set_aside_cents,
                    "amortPayoffPrincipalCents",
                )?;
                let mut reb_left = amort_reb_eff;
                let reb_p = reb_left.min(dep_prin_gross);
                reb_left -= reb_p;
                let dep_prin = dep_prin_gross - reb_p;
                let dep_int_raw = dep_int;
                let reb_i = reb_left.min(dep_int_raw.max(0));
                let dep_int = dep_int_raw - reb_i;
                if amort_reb_eff > 0 {
                    settled_origination_fee_rebate_cents = amort_reb_eff;
                }
                set_aside_cents = 0;
                amort_opening_int_remaining = 0;
                amort_fee_pushed_int = 0;
                amort_io_overpaid_credit = 0;
                amort_unapplied_int_credit = 0;
                total_paid_prin_running =
                    checked_add_i64(total_paid_prin_running, dep_prin, "totalPaidPrincipalCents")?;
                running_loan_principal = 0;
                let settled_total = payoff_on_eff.payoff_total - amort_reb_eff;
                let remaining = net_cash - settled_total;
                total_overpayment_cents =
                    checked_add_i64(total_overpayment_cents, remaining, "unallocatedOverpaymentCents")?;
                amort_paid_off = true;
                paid_off_date = Some(*eff);
                amort_settled_on = Some(*eff);
                amort_closing_deposits.push(dep.id.clone());
                amort_post_near_payoff = Some((*eff, 0, 0));
                amort_np_waiting = 0;
                drop_bill_fees_after_payoff(&mut bills, &bill_dates, *eff, input.fees_count_toward_delinquency);

                // Issue #140: The closing payment goes on the bills it closes, oldest first, like every other payment.
                let mut int_left = dep_int.max(0);
                let mut cash_left = checked_add_i64(dep_int, dep_prin, "amortPayoffCashCents")?.max(0);
                for b in &mut bills {
                    let fee_in_total = if input.fees_count_toward_delinquency {
                        b.scheduled_fees_cents
                    } else {
                        0
                    };
                    let room = (b.total_due_cents - fee_in_total - b.paid_interest_cents - b.paid_principal_cents)
                        .clamp(0, b.remaining_due_cents);
                    let spent = cash_left.min(room);
                    if spent <= 0 {
                        continue;
                    }
                    let pi = int_left.min(spent);
                    let pp = spent - pi;
                    int_left -= pi;
                    cash_left -= spent;
                    b.paid_interest_cents = checked_add_i64(b.paid_interest_cents, pi, "paidInterestCents")?;
                    b.paid_principal_cents = checked_add_i64(b.paid_principal_cents, pp, "paidPrincipalCents")?;
                    b.total_paid_cents = checked_add_i64(b.total_paid_cents, spent, "billTotalPaidCents")?;
                    b.remaining_due_cents = (b.remaining_due_cents - spent).max(0);
                    match bill_allocs.iter_mut().find(|a| a.bill_no == b.bill_no) {
                        Some(a) => {
                            a.allocated_interest_cents = pi;
                            a.allocated_principal_cents = pp;
                            a.total_cents = checked_add_i64(a.total_cents, spent, "billAllocTotalCents")?;
                            a.bill_remaining_after_cents = b.remaining_due_cents;
                        }
                        None => {
                            touched.push(b.bill_no);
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
                for a in &bill_allocs {
                    if let Some(b) = bills.iter_mut().find(|b| b.bill_no == a.bill_no) {
                        b.payments.push(BillPaymentSlice {
                            deposit_id: dep.id.clone(),
                            effective_date: eff.to_iso(),
                            allocated_fees_cents: a.allocated_fees_cents,
                            allocated_interest_cents: a.allocated_interest_cents,
                            allocated_principal_cents: a.allocated_principal_cents,
                            total_cents: a.total_cents,
                        });
                        b.split_payment = b.payments.len() > 1;
                    }
                }

                // Close bills due on or before payoff date without mutating scheduled principal
                for (b, &(_, due_y)) in bills.iter_mut().zip(bill_dates.iter()) {
                    if due_y <= *eff {
                        b.remaining_due_cents = 0;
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
                    net_applied_cents: settled_total,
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

            // Issue #49 Rule 2 (near-payoff on AMORTIZED) & #141/#142:
            // After the last due date no bill is left for the days since then, so every payment settles them on its own day.
            let near_payoff = pays("PRINCIPAL")
                && net_cash
                    >= checked_add_i64(payoff_on_eff.effective_rem_prin, set_aside_cents, "amortNearPayoffNeed")?;
            let after_last_due = bill_dates.last().is_some_and(|&(_, last)| *eff > last)
                && (pays("INTEREST") || pays("PRINCIPAL"));
            if !is_principal_only
                && payoff_on_eff.effective_rem_prin > 0
                && (near_payoff || after_last_due)
            {
                // `AT_END` interest waits until the principal is paid: it comes last, and bears no interest (#128).
                let waiting = bill_dates
                    .iter()
                    .rposition(|&(_, d)| d <= *eff)
                    .map_or(opening_at_end_int, |li| at_end_carried_after.get(li).copied().unwrap_or(0))
                    .min(payoff_on_eff.total_unpaid_interest);
                // A near payoff pays the fees and interest to this day first (#49); otherwise the payment's own order counts (#141).
                let mut order: Vec<&str> = active_buckets.iter().map(String::as_str).collect();
                if near_payoff {
                    order.sort_unstable(); // FEES, INTEREST, PRINCIPAL
                }
                let (mut remaining, mut int_due, mut dep_prin) = (0i64, 0i64, 0i64);
                let mut after_parts = net_cash;
                for part in order {
                    let (owed, cash) = match part {
                        "FEES" => (fees_owed, &mut remaining),
                        "INTEREST" => (payoff_on_eff.total_unpaid_interest - waiting, &mut int_due),
                        _ => (payoff_on_eff.effective_rem_prin + set_aside_cents, &mut dep_prin),
                    };
                    *cash = after_parts.min(owed.max(0));
                    after_parts -= *cash;
                }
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
                            if let Some(ls) = b.payments.last_mut().filter(|s| s.deposit_id == dep.id) {
                                ls.allocated_fees_cents = checked_add_i64(ls.allocated_fees_cents, pf, "sliceFeeCents")?;
                                ls.total_cents = checked_add_i64(ls.total_cents, pf, "sliceTotalCents")?;
                            } else {
                                b.payments.push(BillPaymentSlice {
                                    deposit_id: dep.id.clone(),
                                    effective_date: eff.to_iso(),
                                    allocated_fees_cents: pf,
                                    allocated_interest_cents: 0,
                                    allocated_principal_cents: 0,
                                    total_cents: pf,
                                });
                            }
                            b.split_payment = b.payments.len() > 1;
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
                remaining = after_parts;
                let waiting_paid = if pays("INTEREST") { remaining.min(waiting) } else { 0 };
                remaining -= waiting_paid;
                amort_np_waiting = waiting - waiting_paid;
                let dep_int = checked_add_i64(int_due, waiting_paid, "depositInterestCents")?;
                let rem_int_after = if payoff_on_eff.excess_int_credit > 0 && dep_int == 0 {
                    -checked_add_i64(
                        payoff_on_eff.excess_int_credit,
                        payoff_on_eff.unabsorbable_int_credit,
                        "amortNpInt",
                    )?
                } else {
                    (payoff_on_eff.total_unpaid_interest - dep_int).max(0)
                };
                set_aside_cents -= (dep_prin - payoff_on_eff.effective_rem_prin).max(0);
                let rem_prin_after = (payoff_on_eff.effective_rem_prin - dep_prin).max(0);
                amort_opening_int_remaining = 0;
                amort_fee_pushed_int = 0;
                amort_io_overpaid_credit = 0;
                amort_unapplied_int_credit = 0;
                total_paid_prin_running =
                    checked_add_i64(total_paid_prin_running, dep_prin, "totalPaidPrincipalCents")?;
                running_loan_principal = rem_prin_after;
                if dep_prin > 0 {
                    amort_prin_timeline.push((*eff, running_loan_principal));
                }
                amort_post_near_payoff = Some((*eff, rem_prin_after, rem_int_after));
                amort_closing_deposits.push(dep.id.clone());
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

                // #141: Money that `applyTo` keeps from what is still owed is left over, as in every other branch.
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
                if pp > 0 {
                    amort_paid_ahead.borrow_mut().push((*eff, -pp));
                }
                total_paid_prin_running =
                    checked_add_i64(total_paid_prin_running, dep_prin, "totalPaidPrincipalCents")?;
                running_loan_principal = (running_loan_principal - dep_prin).max(0);
                if dep_prin > 0 {
                    amort_prin_timeline.push((*eff, running_loan_principal));
                    let reclass_po = refresh_io_bills(
                        &amort_prin_timeline,
                        Some(*eff),
                        true,
                        &mut bills,
                        &bill_dates,
                        &mut deferred_carried_after,
                        &mut next_bill_carried_after,
                        &mut at_end_carried_after,
                        &is_io_bill,
                        &period_anchor_days,
                    )?;
                    if reclass_po > 0 {
                        let off_fp = reclass_po.min(amort_fee_pushed_int);
                        amort_fee_pushed_int -= off_fp;
                        amort_io_overpaid_credit = checked_add_i64(
                            amort_io_overpaid_credit,
                            reclass_po - off_fp,
                            "amortIoCredit",
                        )?;
                    }
                }
                let principal_gone = running_loan_principal == 0 && set_aside_cents == 0;
                let past_last_due = bill_dates.last().is_some_and(|&(_, last)| *eff > last);
                if dep_prin > 0 && (principal_gone || past_last_due) {
                    // No balance is left to charge interest on, so no later bill may add any (#127).
                    // After the last due date the interest to this day stays owed, on the balance there was until now (#141).
                    // Interest paid ahead for later bills is refunded to unallocated overpayment.
                    let int_left = checked_sub_i64(
                        payoff_on_eff.total_unpaid_interest,
                        payoff_on_eff.unearned_interest_paid,
                        "amortInterestAfterPrincipal",
                    )?;
                    dep_int = int_left.min(0);
                    remaining = checked_sub_i64(remaining, dep_int, "unallocatedOverpaymentCents")?;
                    amort_opening_int_remaining = 0;
                    amort_fee_pushed_int = 0;
                    amort_io_overpaid_credit = 0;
                    amort_unapplied_int_credit = 0;
                    let fees_left = sum_unpaid_fees_at(*eff, &bills, &bill_dates, &dated_fees)?;
                    if principal_gone && int_left <= 0 && fees_left == 0 {
                        amort_paid_off = true;
                        paid_off_date = Some(*eff);
                        amort_settled_on = Some(*eff);
                        amort_closing_deposits.push(dep.id.clone());
                        amort_post_near_payoff = Some((*eff, 0, 0));
                        amort_np_waiting = 0;
                        drop_bill_fees_after_payoff(&mut bills, &bill_dates, *eff, input.fees_count_toward_delinquency);
                        for (b, &(_, due_y)) in bills.iter_mut().zip(bill_dates.iter()) {
                            if due_y <= *eff {
                                b.remaining_due_cents = 0;
                                b.days_past_due = 0;
                                b.status = "PAID".into();
                            }
                        }
                    } else {
                        let int_owed = int_left.max(0);
                        amort_np_waiting = bill_dates
                            .iter()
                            .rposition(|&(_, d)| d <= *eff)
                            .map_or(opening_at_end_int, |li| at_end_carried_after.get(li).copied().unwrap_or(0))
                            .min(int_owed);
                        amort_post_near_payoff = Some((*eff, running_loan_principal, int_owed));
                        accrual_lines.push(AccrualStretchLine {
                            from_date: eff.to_iso(),
                            to_date: eff.to_iso(),
                            days: 0,
                            principal_cents: running_loan_principal,
                            annual_rate_bps: (rate_timeline.effective_rate_at(*eff) + 50) / 100,
                            annual_rate_pct: Some((rate_timeline.effective_rate_at(*eff) as f64) / 10_000.0),
                            convention: input.convention,
                            interest_cents: 0,
                            note: Some("Amortized near-payoff settlement".into()),
                        });
                    }
                }
                total_overpayment_cents =
                    checked_add_i64(total_overpayment_cents, remaining, "unallocatedOverpaymentCents")?;
                deposit_traces.push(DepositAllocationTrace {
                    deposit_id: dep.id.clone(),
                    effective_date: eff.to_iso(),
                    channel: dep.channel.clone(),
                    note: dep.note.clone(),
                    gross_amount_cents: dep.amount_cents,
                    refunded_cents: refunded_as_of,
                    net_applied_cents: checked_add_i64(dep_prin, dep_int, "netAppliedCents")?,
                    excess_to_principal_cents: dep_prin,
                    unallocated_excess_cents: remaining,
                    allocated_fees_cents: 0,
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
                        let skip_unopened_fee = bucket == "FEES"
                            && bill_dates[bi].0 > *eff
                            && (fees_only(dep) || bills[..bi].iter().any(|p| p.remaining_due_cents > 0));
                        if skip_unopened_fee {
                            continue;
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
                                let cap = if input.fees_count_toward_delinquency {
                                    due
                                } else {
                                    due.min(b.remaining_due_cents)
                                };
                                let pay = remaining.min(cap);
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
                let pushed_v = credit_dated_fee_gaps(
                    &dep.id,
                    *eff,
                    net_cash,
                    if fees_only(dep) { 0 } else { dated_fees_paid_before_bills },
                    &bill_rem_before,
                    &due_indices,
                    &mut bills,
                    &bill_dates,
                )?;
                if pushed_v > 0 {
                    let off_io = pushed_v.min(amort_io_overpaid_credit);
                    amort_io_overpaid_credit -= off_io;
                    amort_fee_pushed_int = checked_add_i64(
                        amort_fee_pushed_int,
                        pushed_v - off_io,
                        "amortFeePushedInt",
                    )?;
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
                    let block_unopened_fee = bill_dates[bi].0 > *eff
                        && (fees_only(dep) || bills[..bi].iter().any(|p| p.remaining_due_cents > 0));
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
                                // #145 Small #23: Never raid unopened future bills' per-term fees on FEES-only
                                // payments or while earlier bills remain unpaid.
                                if block_unopened_fee {
                                    continue;
                                }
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
                let pushed_h = credit_dated_fee_gaps(
                    &dep.id,
                    *eff,
                    net_cash,
                    if fees_only(dep) { 0 } else { dated_fees_paid_before_bills },
                    &bill_rem_before,
                    &sweep_indices,
                    &mut bills,
                    &bill_dates,
                )?;
                if pushed_h > 0 {
                    let off_io = pushed_h.min(amort_io_overpaid_credit);
                    amort_io_overpaid_credit -= off_io;
                    amort_fee_pushed_int = checked_add_i64(
                        amort_fee_pushed_int,
                        pushed_h - off_io,
                        "amortFeePushedInt",
                    )?;
                }
            }

            // Optional excess-to-principal curtailment (#29)
            let mut dep_excess_prin = 0i64;
            if remaining > 0 && dep_excess_to_prin {
                let rem_prin_now = (running_loan_principal - dep_prin).max(0);
                dep_excess_prin = remaining.min(rem_prin_now);
                remaining -= dep_excess_prin;
                if dep_excess_prin > 0 {
                    amort_paid_ahead.borrow_mut().push((*eff, -dep_excess_prin));
                }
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
            set_aside_cents -= (dep_prin - running_loan_principal).clamp(0, set_aside_cents);
            running_loan_principal = (running_loan_principal - dep_prin).max(0);
            if dep_prin > 0 {
                amort_prin_timeline.push((*eff, running_loan_principal));
                let reclass_dep = refresh_io_bills(
                    &amort_prin_timeline,
                    Some(*eff),
                    true,
                    &mut bills,
                    &bill_dates,
                    &mut deferred_carried_after,
                    &mut next_bill_carried_after,
                    &mut at_end_carried_after,
                    &is_io_bill,
                    &period_anchor_days,
                )?;
                if reclass_dep > 0 {
                    let off_fp = reclass_dep.min(amort_fee_pushed_int);
                    amort_fee_pushed_int -= off_fp;
                    amort_io_overpaid_credit = checked_add_i64(
                        amort_io_overpaid_credit,
                        reclass_dep - off_fp,
                        "amortIoCredit",
                    )?;
                }
            }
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

        // #147: Execute remaining AMORTIZED forward-dated cash refunds / ad-hoc refunds on or before snapshot.
        loop {
            let next_i = (0..forward_refunds.len())
                .find(|&i| !processed_fwd_refund[i] && forward_refunds[i].eff <= snapshot);
            let Some(ri) = next_i else { break; };
            processed_fwd_refund[ri] = true;
            let rf_ev = &forward_refunds[ri];
            let ref_d = rf_ev.eff;
            let was_paid_off = amort_paid_off
                || (running_loan_principal == 0 && set_aside_cents == 0 && amort_post_near_payoff.is_some_and(|(_, p, i)| p == 0 && i <= 0));
            let bills_int_before_rf: i64 = bills.iter().map(|b| b.paid_interest_cents).sum();
            let (rev_prin, rev_int, _rev_fees) = apply_cash_refund_event(
                ref_d,
                &rf_ev.refund,
                rf_ev.linked_dep_id.as_deref(),
                rf_ev.adhoc_dep,
                was_paid_off,
                running_loan_principal,
                &mut total_refunded_cents,
                &mut total_overpayment_cents,
                &mut deposit_traces,
                &mut bills,
                &bill_dates,
                &mut bill_reopen_due_floor,
                &mut dated_fees,
            )?;
            let bills_int_restored = (bills_int_before_rf - bills.iter().map(|b| b.paid_interest_cents).sum::<i64>()).max(0);
            let unbilled_rev_int = (rev_int - bills_int_restored).max(0);
            if rev_prin > 0 || rev_int > 0 {
                let po_prev = amort_settled_on.or(paid_off_date);
                if was_paid_off && settled_on_any.is_none() {
                    settled_on_any = po_prev.or(Some(ref_d));
                }
                if was_paid_off {
                    reopened_on_any = Some(reopened_on_any.map_or(ref_d, |e| e.max(ref_d)));
                    amort_paid_off = false;
                    paid_off_date = None;
                }
                running_loan_principal = checked_add_i64(running_loan_principal, rev_prin, "amortRefundPrin")?;
                total_paid_prin_running = (total_paid_prin_running - rev_prin).max(0);
                if rev_prin > 0 {
                    amort_prin_timeline.push((ref_d, running_loan_principal));
                    if was_paid_off {
                        principal_moves.borrow_mut().push((ref_d, rev_prin));
                    } else {
                        amort_refund_moves.borrow_mut().push((ref_d, rev_prin));
                    }
                }
                if let Some((np_d, np_p, np_i)) = amort_post_near_payoff {
                    let acc = if ref_d > np_d && np_p > 0 {
                        accrue_across_rates_and_anchors(
                            np_p, np_d, ref_d, effective_base_rate_m, &rate_overrides_m,
                            input.convention, input.rounding_mode, effective_anchor_opt,
                            &anchor_schedule, ppy_u32, None, None,
                        )?.0
                    } else {
                        0
                    };
                    amort_post_near_payoff = Some((
                        ref_d.max(np_d),
                        checked_add_i64(np_p, rev_prin, "amortRefundNpPrin")?,
                        checked_add_i64(checked_add_i64(np_i, acc, "amortRefundNpInt")?, rev_int, "amortRefundNpInt")?,
                    ));
                } else if unbilled_rev_int > 0 {
                    amort_opening_int_remaining = checked_add_i64(amort_opening_int_remaining, unbilled_rev_int, "amortRefundOpenInt")?;
                }
                if was_paid_off {
                    rebuild_reopened_bills_after_payoff(
                        po_prev.unwrap_or(ref_d), ref_d, rev_prin, rev_int, false,
                        paid_ahead_for_refund(rf_ev.linked_dep_id.as_deref()), active_regular_pmt,
                        input.billing_model, input.convention, input.rounding_mode,
                        use_anchor_for_conv, effective_first_anchor,
                        effective_base_rate_m, &rate_overrides_m, &anchor_schedule,
                        &period_anchor_days, &period_freqs_cell.borrow(), active_freq_cell.get(),
                        active_sm_pair, false, &mut bills, &bill_dates,
                        &mut deposit_traces, &mut bill_reopen_due_floor,
                    )?;
                }
            }
        }
        // Apply all remaining AMORTIZED lifecycle events on or before snapshot in exact phase order (#96, #98, #99, #114).
        while amort_lc_idx < amort_lifecycle_dates.len() && amort_lifecycle_dates[amort_lc_idx] <= snapshot {
            let d = amort_lifecycle_dates[amort_lc_idx];
            amort_lc_idx += 1;
            let mut earliest_lc2_d: Option<Ymd> = None;
            while am_mod_idx < bal_mods_as_of_snapshot.len()
                && bal_mods_as_of_snapshot[am_mod_idx].0 <= d
            {
                let (md, amt) = bal_mods_as_of_snapshot[am_mod_idx];
                am_mod_idx += 1;
                running_loan_principal =
                    checked_add_i64(running_loan_principal, amt, "runningLoanPrincipalCents")?.max(0);
                amort_prin_timeline.push((md, running_loan_principal));
                earliest_lc2_d = Some(earliest_lc2_d.map_or(md, |e| e.min(md)));
                apply_bal_mod_to_amort_np(md, amt, &mut amort_post_near_payoff, &mut accrual_lines)?;
                if amt > 0 && running_loan_principal > 0 {
                    let was_po = amort_paid_off || amort_settled_on.is_some() && running_loan_principal == amt;
                    let po_prev = amort_settled_on.or(paid_off_date);
                    amort_paid_off = false;
                    paid_off_date = None;
                    if was_po {
                        if let Some(sd) = po_prev {
                            settled_on_any = settled_on_any.or(Some(sd));
                            reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                            rebuild_reopened_bills_after_payoff(
                                sd, md, amt, 0, true, false, active_regular_pmt,
                                input.billing_model, input.convention, input.rounding_mode,
                                use_anchor_for_conv, effective_first_anchor,
                                effective_base_rate_m, &rate_overrides_m, &anchor_schedule,
                                &period_anchor_days, &period_freqs_cell.borrow(), active_freq_cell.get(),
                                active_sm_pair, false, &mut bills, &bill_dates,
                                &mut deposit_traces, &mut bill_reopen_due_floor,
                            )?;
                        }
                    }
                }
            }
            let prev_p_lc2 = running_loan_principal;
            apply_amort_forgive_up_to(
                d,
                false,
                &mut am_forgive_idx,
                &mut am_int_adj_idx,
                &mut running_loan_principal,
                total_paid_prin_running,
                &mut amort_opening_int_remaining,
                &mut amort_fee_pushed_int,
                &mut amort_io_overpaid_credit,
                &mut amort_forgiven_prin,
                &mut amort_forgiven_int,
                &mut set_aside_cents,
                &mut total_capitalized_principal_cents,
                &mut total_set_aside_from_principal_cents,
                &mut amort_unapplied_int_credit,
                &mut total_forgiven_cents,
                &mut amort_paid_off,
                &mut paid_off_date,
                &mut amort_post_near_payoff,
                &mut bills,
                &bill_dates,
                &deferred_carried_after,
                &next_bill_carried_after,
                &at_end_carried_after,
                &mut dated_fees,
            )?;
            if amort_paid_off && amort_settled_on.is_none() {
                amort_settled_on = paid_off_date;
            }
            apply_amort_int_adjs_up_to(
                d,
                &mut am_int_adj_idx,
                &mut amort_opening_int_remaining,
                &mut amort_unapplied_int_credit,
                &mut running_loan_principal,
                &mut amort_post_near_payoff,
            )?;
            apply_amort_cap_and_set_aside_up_to(
                d,
                false,
                &mut am_cap_idx,
                &mut am_sa_idx,
                &mut running_loan_principal,
                &mut amort_opening_int_remaining,
                &mut amort_fee_pushed_int,
                &mut set_aside_cents,
                &mut total_capitalized_principal_cents,
                &mut total_set_aside_from_principal_cents,
                &mut total_set_aside_from_interest_cents,
                &mut bills,
                &bill_dates,
                &mut dated_fees,
            )?;
            if running_loan_principal != prev_p_lc2 {
                amort_prin_timeline.push((d, running_loan_principal));
                earliest_lc2_d = Some(earliest_lc2_d.map_or(d, |e| e.min(d)));
            }
            if let Some(cd) = earliest_lc2_d {
                let reclass_lc2 = refresh_io_bills(
                    &amort_prin_timeline,
                    Some(cd),
                    true,
                    &mut bills,
                    &bill_dates,
                    &mut deferred_carried_after,
                    &mut next_bill_carried_after,
                    &mut at_end_carried_after,
                    &is_io_bill,
                    &period_anchor_days,
                )?;
                if reclass_lc2 > 0 {
                    let off_fp = reclass_lc2.min(amort_fee_pushed_int);
                    amort_fee_pushed_int -= off_fp;
                    amort_io_overpaid_credit = checked_add_i64(
                        amort_io_overpaid_credit,
                        reclass_lc2 - off_fp,
                        "amortIoCredit",
                    )?;
                }
            }
            apply_re_age_up_to(
                d,
                &mut re_age_idx,
                &mut bills,
                &mut bill_dates,
                &mut deferred_carried_after,
                &mut next_bill_carried_after,
                &mut at_end_carried_after,
                &mut period_anchor_days,
                &mut is_io_bill,
                &mut warnings,
                post_last_bill_anchor,
                active_sm_pair,
            )?;
            if !amort_paid_off && amort_post_near_payoff.is_none() {
                let dated_fees_at_d: i64 = if d == snapshot
                    && default_waterfall.first().is_some_and(|b| b == "FEES")
                    && !input.fees_count_toward_delinquency
                {
                    dated_fees
                        .iter()
                        .filter(|df| {
                            df.effective_date <= d && df.waived_date.is_none_or(|w| d < w)
                        })
                        .map(|df| (df.amount_cents - df.paid_cents).max(0))
                        .sum()
                } else {
                    0
                };
                apply_live_recalc_up_to(
                    d,
                    false,
                    &mut live_recalc_idx,
                    &mut live_recalc_occurred,
                    &mut active_regular_pmt,
                    LiveRecalcContext {
                        real_principal: running_loan_principal,
                        interest_to: None,
                        bal_mods_applied: am_mod_idx,
                        cur_set_aside: set_aside_cents,
                        future_unpaid_dated_fees: dated_fees_at_d,
                        future_opening_int: if d == snapshot {
                            amort_opening_int_remaining.max(0)
                        } else {
                            0
                        },
                        future_int_credit: if d == snapshot {
                            amort_unapplied_int_credit.max(0)
                        } else {
                            0
                        },
                    },
                    &mut bills,
                    &bill_dates,
                    &mut deferred_carried_after,
                    &mut next_bill_carried_after,
                    &mut at_end_carried_after,
                    &period_anchor_days,
                    &is_io_bill,
                )?;
            }
            if modify_idx < modify_events.len()
                && modify_events[modify_idx].eff <= d
                && amort_fee_pushed_int > 0
            {
                amort_opening_int_remaining = checked_add_i64(
                    amort_opening_int_remaining,
                    amort_fee_pushed_int,
                    "modifyFeePushedInt",
                )?;
                amort_fee_pushed_int = 0;
            }
            apply_modify_up_to(
                d,
                false,
                &mut modify_idx,
                &mut running_loan_principal,
                &mut amort_opening_int_remaining,
                None,
                Some(&mut opening_deferred_int),
                &mut set_aside_cents,
                &mut total_forgiven_cents,
                &mut total_capitalized_principal_cents,
                &mut total_set_aside_from_principal_cents,
                &mut total_set_aside_from_interest_cents,
                &mut active_regular_pmt,
                &mut bills,
                &mut bill_dates,
                &mut deferred_carried_after,
                &mut next_bill_carried_after,
                &mut at_end_carried_after,
                &mut period_anchor_days,
                &mut is_io_bill,
                &mut modifications_records,
                &mut post_last_bill_anchor,
                &mut active_sm_pair,
            )?;
            opening_deferred_int_cell.set(opening_deferred_int);
            sm_pair_cell.set(active_sm_pair);
            if apply_frequency_up_to(
                d,
                false,
                &mut frequency_idx,
                running_loan_principal,
                amort_opening_int_remaining,
                set_aside_cents,
                &mut active_regular_pmt,
                &mut bills,
                &mut bill_dates,
                &mut deferred_carried_after,
                &mut next_bill_carried_after,
                &mut at_end_carried_after,
                &mut period_anchor_days,
                &mut is_io_bill,
                &mut post_last_bill_anchor,
                &mut active_sm_pair,
            )? {
                sm_pair_cell.set(active_sm_pair);
            }
        }

        // Apply any remaining balance mods up to snapshot
        let mut earliest_end_bm: Option<Ymd> = None;
        while am_mod_idx < bal_mods_as_of_snapshot.len() {
            let (md, amt) = bal_mods_as_of_snapshot[am_mod_idx];
            am_mod_idx += 1;
            running_loan_principal = checked_add_i64(running_loan_principal, amt, "runningLoanPrincipalCents")?.max(0);
            amort_prin_timeline.push((md, running_loan_principal));
            earliest_end_bm = Some(earliest_end_bm.map_or(md, |e| e.min(md)));
            apply_bal_mod_to_amort_np(md, amt, &mut amort_post_near_payoff, &mut accrual_lines)?;
            if amt > 0 && running_loan_principal > 0 {
                let was_po = amort_paid_off || amort_settled_on.is_some() && running_loan_principal == amt;
                let po_prev = amort_settled_on.or(paid_off_date);
                amort_paid_off = false;
                paid_off_date = None;
                if was_po {
                    if let Some(sd) = po_prev {
                        settled_on_any = settled_on_any.or(Some(sd));
                        reopened_on_any = Some(reopened_on_any.map_or(md, |e| e.max(md)));
                        rebuild_reopened_bills_after_payoff(
                            sd, md, amt, 0, true, false, active_regular_pmt,
                            input.billing_model, input.convention, input.rounding_mode,
                            use_anchor_for_conv, effective_first_anchor,
                            effective_base_rate_m, &rate_overrides_m, &anchor_schedule,
                            &period_anchor_days, &period_freqs_cell.borrow(), active_freq_cell.get(),
                            active_sm_pair, false, &mut bills, &bill_dates,
                            &mut deposit_traces, &mut bill_reopen_due_floor,
                        )?;
                    }
                }
            }
        }
        if let Some(cd) = earliest_end_bm {
            let reclass_end = refresh_io_bills(
                &amort_prin_timeline,
                Some(cd),
                true,
                &mut bills,
                &bill_dates,
                &mut deferred_carried_after,
                &mut next_bill_carried_after,
                &mut at_end_carried_after,
                &is_io_bill,
                &period_anchor_days,
            )?;
            if reclass_end > 0 {
                let off_fp = reclass_end.min(amort_fee_pushed_int);
                amort_fee_pushed_int -= off_fp;
                amort_io_overpaid_credit = checked_add_i64(
                    amort_io_overpaid_credit,
                    reclass_end - off_fp,
                    "amortIoCredit",
                )?;
            }
        }
        // Apply any remaining future live_recalc batches already agreed (e.g. temporary rate `until > snapshot`, #105/#106).
        let amort_unpaid_dated_fees_snap: i64 = if default_waterfall.first().is_some_and(|b| b == "FEES")
            && !input.fees_count_toward_delinquency
        {
            dated_fees
                .iter()
                .filter(|df| {
                    df.effective_date <= snapshot
                        && df.waived_date.is_none_or(|w| snapshot < w)
                })
                .map(|df| (df.amount_cents - df.paid_cents).max(0))
                .sum()
        } else {
            0
        };
        if !amort_paid_off && amort_post_near_payoff.is_none() {
            apply_live_recalc_up_to(
                last_bill_date,
                false,
                &mut live_recalc_idx,
                &mut live_recalc_occurred,
                &mut active_regular_pmt,
                LiveRecalcContext {
                    real_principal: running_loan_principal,
                    interest_to: None,
                    bal_mods_applied: am_mod_idx,
                    cur_set_aside: set_aside_cents,
                    future_unpaid_dated_fees: amort_unpaid_dated_fees_snap,
                    future_opening_int: amort_opening_int_remaining.max(0),
                    future_int_credit: amort_unapplied_int_credit.max(0),
                },
                &mut bills,
                &bill_dates,
                &mut deferred_carried_after,
                &mut next_bill_carried_after,
                &mut at_end_carried_after,
                &period_anchor_days,
                &is_io_bill,
            )?;
        }
        if let Some(hook) = late_fee_hook {
            flush_late_fee_cutoffs(
                None,
                hook,
                &bills,
                &bill_dates,
                running_loan_principal,
                &mut dated_fees,
                true,
            )?;
        }
        // Issue #135: Reopen a settled AMORTIZED loan when a later dated fee, interest adjustment, or advance is owed as of snapshot.
        let snap_unpaid_fees_amort = sum_unpaid_fees_at(snapshot, &bills, &bill_dates, &dated_fees)?;
        if amort_paid_off
            && (snap_unpaid_fees_amort > 0
                || amort_post_near_payoff.is_some_and(|(_, p, i)| p > 0 || i > 0))
        {
            amort_paid_off = false;
            paid_off_date = None;
        }
        if !amort_paid_off {
            if let Some(settled_on) = amort_settled_on {
                let last_bill_idx = bills.len().saturating_sub(1);
                let past_maturity = bill_dates.last().is_some_and(|&(_, ld)| ld < snapshot);
                for (bi, (b, &(_, due_y))) in bills.iter_mut().zip(bill_dates.iter()).enumerate() {
                    let is_last_post_mat = past_maturity && bi == last_bill_idx;
                    let collapse_settled = due_y <= settled_on && b.remaining_due_cents == 0 && b.total_paid_cents < b.total_due_cents;
                    // #145 Small #16: Only collapse interim bills strictly on or before the reopening date so a reopened
                    // advance/refund billed on the next scheduled bill turns PAST_DUE on time instead of rolling forever!
                    let collapse_interim = if let Some(rd) = reopened_on_any {
                        !is_last_post_mat
                            && due_y <= rd
                            && due_y < snapshot
                            && b.remaining_due_cents > 0
                    } else {
                        !is_last_post_mat
                            && due_y < snapshot
                            && b.remaining_due_cents > 0
                    };
                    if collapse_settled || collapse_interim {
                        b.scheduled_interest_cents = b.paid_interest_cents;
                        b.scheduled_principal_cents = b.paid_principal_cents;
                        b.scheduled_fees_cents = b.paid_fees_cents;
                        b.total_due_cents = b.total_paid_cents;
                        b.remaining_due_cents = 0;
                        b.days_past_due = 0;
                        b.status = "PAID".into();
                        if b.total_paid_cents == 0 {
                            b.opening_balance_cents = 0;
                            b.closing_balance_cents = 0;
                        }
                    }
                }
            }
        }
        amort_unapplied_int_credit_final = amort_unapplied_int_credit;
        amort_fee_pushed_int_final = amort_fee_pushed_int;
        amort_io_overpaid_credit_final = amort_io_overpaid_credit;
        amort_prin_timeline_final = amort_prin_timeline;
        amort_post_near_payoff_final = amort_post_near_payoff;
        if let Some((_, _, np_i)) = amort_post_near_payoff {
            closing_at_end_int = amort_np_waiting.min(np_i.max(0));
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
        for (bi, (b, &(open_ymd, due_ymd))) in bills.iter_mut().zip(bill_dates.iter()).enumerate() {
            let eff_due_ymd = bill_reopen_due_floor
                .get(bi)
                .and_then(|o| *o)
                .map_or(due_ymd, |fl| due_ymd.max(fl));
            b.split_payment = b.payments.len() > 1;
            if b.remaining_due_cents == 0 {
                b.status = "PAID".into();
                // Issue #29: skip empty $0 trailing bills when counting `billsPaid` and `lastSatisfiedBillNo`
                if b.total_due_cents > 0 {
                    bills_paid += 1;
                    last_satisfied_bill_no = Some(b.bill_no);
                }
            } else if eff_due_ymd < snapshot {
                let dpd = days_between_convention(eff_due_ymd, snapshot, DayCountConvention::ActualActual).max(0);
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
        unearned_interest_paid_cents,
    ) = if cancel_date_as_of.is_some() {
        unpaid_fees_now = 0;
        set_aside_cents = 0;
        (0, 0, 0, 0, 0, 0, 0)
    } else if matches!(
        input.billing_model,
        BillingModel::DailySimpleInterest | BillingModel::MonthlyOnBalance
    ) {
        let pd = calc_per_diem(dsi_principal)?;
        let eff_dsi_unpaid_int = dsi_unpaid_interest.max(0);
        let raw_payoff = checked_add_i64(
            checked_add_i64(
                checked_add_i64(dsi_principal, set_aside_cents, "payoffQuoteCents")?,
                eff_dsi_unpaid_int,
                "payoffQuoteCents",
            )?,
            unpaid_fees_now,
            "payoffQuoteCents",
        )?;
        // Issue #74 & #150: Subtract unused-day payoff credit (MOB) and excess unapplied interest credit (DSI & MOB) on open loans!
        if (dsi_principal > 0 || set_aside_cents > 0) && dsi_unpaid_interest < 0 {
            let raw_cr = -dsi_unpaid_interest;
            let prin_and_sa = checked_add_i64(dsi_principal, set_aside_cents, "unusedInterestCreditCents")?;
            let applied_cr = raw_cr.min(prin_and_sa);
            if raw_cr > applied_cr {
                warnings.push(ServicingWarning {
                    code: "INTEREST_CREDIT_EXCEEDS_BALANCE".into(),
                    id: None,
                    date: Some(snapshot.to_iso()),
                    message: format!(
                        "Unapplied interest credit ({}¢) exceeds remaining principal and set-aside ({}¢) on snapshot date {}; {}¢ could not be applied against principal (record a cash refund if due).",
                        raw_cr,
                        prin_and_sa,
                        snapshot.to_iso(),
                        raw_cr - applied_cr
                    ),
                });
            }
            if applied_cr > 0 {
                unused_interest_credit_cents = checked_add_i64(
                    unused_interest_credit_cents,
                    applied_cr,
                    "unusedInterestCreditCents",
                )?;
            }
        }
        let payoff_total = if (dsi_principal > 0 || set_aside_cents > 0) && unused_interest_credit_cents > 0 {
            (raw_payoff - unused_interest_credit_cents).max(unpaid_fees_now)
        } else {
            raw_payoff
        };
        (dsi_principal, eff_dsi_unpaid_int, payoff_total, pd, 0i64, dsi_principal, 0i64)
    } else if amort_paid_off {
        unpaid_fees_now = 0;
        set_aside_cents = 0;
        (0, 0, 0, 0, 0, 0, 0)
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
                effective_anchor_opt,
                &anchor_schedule,
                ppy_u32,
                Some(&mut accrual_lines),
                Some("Amortized post-near-payoff accrual"),
            )?
            .0
        } else {
            if !accrual_lines.iter().any(|l| {
                matches!(
                    l.note.as_deref(),
                    Some("Amortized post-near-payoff accrual" | "Amortized near-payoff settlement")
                )
            }) {
                accrual_lines.push(AccrualStretchLine {
                    from_date: np_d.to_iso(),
                    to_date: snapshot.to_iso(),
                    days: 0,
                    principal_cents: np_prin,
                    annual_rate_bps: (rate_timeline.effective_rate_at(snapshot) + 50) / 100,
                    annual_rate_pct: Some((rate_timeline.effective_rate_at(snapshot) as f64) / 10_000.0),
                    convention: input.convention,
                    interest_cents: 0,
                    note: Some("Amortized post-near-payoff accrual".into()),
                });
            }
            0
        };
        if let Some((range_through, out_slot)) = payoff_out.as_mut() {
            if held_early_payments_cents == 0 {
                let span = snapshot.days_between(*range_through);
                let mut pr_days = Vec::with_capacity((span + 1) as usize);
                for offset in 0..=span {
                    let d = snapshot.add_days(offset);
                    let stub_d = if d > np_d && np_prin > 0 {
                        accrue_across_rates_and_anchors(
                            np_prin,
                            np_d,
                            d,
                            effective_base_rate_m,
                            &rate_overrides_m,
                            input.convention,
                            input.rounding_mode,
                            effective_anchor_opt,
                            &anchor_schedule,
                            ppy_u32,
                            None,
                            None,
                        )?
                        .0
                    } else {
                        0
                    };
                    let net_i_d = checked_add_i64(np_int, stub_d, "amortNpInt")?;
                    let eff_i_d = net_i_d.max(0);
                    let fees_d = sum_unpaid_fees_at(d, &bills, &bill_dates, &dated_fees)?;
                    let prin_sa_d = checked_add_i64(np_prin, set_aside_cents, "payoffQuoteCents")?;
                    let ex_cr_d = (-net_i_d).max(0).min(prin_sa_d);
                    let po_d = checked_add_i64(
                        checked_add_i64(prin_sa_d - ex_cr_d, eff_i_d, "payoffQuoteCents")?,
                        fees_d,
                        "payoffQuoteCents",
                    )?;
                    pr_days.push(PayoffScheduleDay {
                        date: d.to_iso(),
                        remaining_principal_cents: np_prin,
                        accrued_interest_cents: eff_i_d,
                        unpaid_fees_cents: fees_d,
                        payoff_quote_cents: po_d,
                    });
                }
                **out_slot = Some(pr_days);
            }
        }
        let net_int_signed = checked_add_i64(np_int, stub, "amortNpInt")?;
        let eff_int = net_int_signed.max(0);
        let pd = calc_per_diem(np_prin)?;
        let prin_sa_now = checked_add_i64(np_prin, set_aside_cents, "payoffQuoteCents")?;
        let raw_cr_np = (-net_int_signed).max(0);
        let applied_cr_np = raw_cr_np.min(prin_sa_now);
        if raw_cr_np > applied_cr_np {
            warnings.push(ServicingWarning {
                code: "INTEREST_CREDIT_EXCEEDS_BALANCE".into(),
                id: None,
                date: Some(snapshot.to_iso()),
                message: format!(
                    "Unapplied interest credit ({}¢) exceeds remaining principal and set-aside ({}¢) on snapshot date {}; {}¢ could not be applied against principal (record a cash refund if due).",
                    raw_cr_np,
                    prin_sa_now,
                    snapshot.to_iso(),
                    raw_cr_np - applied_cr_np
                ),
            });
        }
        if applied_cr_np > 0 {
            unused_interest_credit_cents = checked_add_i64(
                unused_interest_credit_cents,
                applied_cr_np,
                "unusedInterestCreditCents",
            )?;
        }
        let payoff_total = checked_add_i64(
            checked_add_i64(prin_sa_now - applied_cr_np, eff_int, "payoffQuoteCents")?,
            unpaid_fees_now,
            "payoffQuoteCents",
        )?;
        (np_prin, eff_int, payoff_total, pd, 0i64, np_prin, 0i64)
    } else {
        if let Some((range_through, out_slot)) = payoff_out.as_mut() {
            if held_early_payments_cents == 0 {
                let span = snapshot.days_between(*range_through);
                let mut pr_days = Vec::with_capacity((span + 1) as usize);
                let pm_ref = principal_moves.borrow();
                let arm_ref = amort_refund_moves.borrow();
                for offset in 0..=span {
                    let d = snapshot.add_days(offset);
                    let qd = compute_amortized_payoff_as_of(
                        d,
                        schedule_start,
                        opening_charged_through,
                        opening_stub_opt,
                        initial_balance,
                        amort_opening_int_remaining,
                        amort_fee_pushed_int_final,
                        amort_io_overpaid_credit_final,
                        &bal_mods_as_of_snapshot,
                        total_paid_principal,
                        amort_forgiven_prin,
                        set_aside_cents,
                        total_capitalized_principal_cents,
                        total_set_aside_from_principal_cents,
                        amort_unapplied_int_credit_final,
                        &pm_ref,
                        &arm_ref,
                        &bills,
                        &bill_dates,
                        &deferred_carried_after,
                        &next_bill_carried_after,
                        &at_end_carried_after,
                        opening_deferred_int,
                        opening_next_bill_int,
                        opening_at_end_int,
                        &dated_fees,
                        effective_base_rate_m,
                        &rate_overrides_m,
                        input.convention,
                        input.rounding_mode,
                        effective_anchor_opt,
                        &anchor_schedule,
                        ppy_u32,
                        &is_io_bill,
                        &amort_prin_timeline_final,
                        None,
                    )?;
                    let fees_d = sum_unpaid_fees_at(d, &bills, &bill_dates, &dated_fees)?;
                    pr_days.push(PayoffScheduleDay {
                        date: d.to_iso(),
                        remaining_principal_cents: qd.real_rem_prin,
                        accrued_interest_cents: qd.total_unpaid_interest,
                        unpaid_fees_cents: fees_d,
                        payoff_quote_cents: qd.payoff_total,
                    });
                }
                **out_slot = Some(pr_days);
            }
        }
        let q = compute_amortized_payoff_as_of(
            snapshot,
            schedule_start,
            opening_charged_through,
            opening_stub_opt,
            initial_balance,
            amort_opening_int_remaining,
            amort_fee_pushed_int_final,
            amort_io_overpaid_credit_final,
            &bal_mods_as_of_snapshot,
            total_paid_principal,
            amort_forgiven_prin,
            set_aside_cents,
            total_capitalized_principal_cents,
            total_set_aside_from_principal_cents,
            amort_unapplied_int_credit_final,
            &principal_moves.borrow(),
            &amort_refund_moves.borrow(),
            &bills,
            &bill_dates,
            &deferred_carried_after,
            &next_bill_carried_after,
            &at_end_carried_after,
            opening_deferred_int,
            opening_next_bill_int,
            opening_at_end_int,
            &dated_fees,
            effective_base_rate_m,
            &rate_overrides_m,
            input.convention,
            input.rounding_mode,
            effective_anchor_opt,
            &anchor_schedule,
            ppy_u32,
            &is_io_bill,
            &amort_prin_timeline_final,
            Some(&mut accrual_lines),
        )?;
        // Issue #80 & #150: Report REAL unpaid principal in `remainingPrincipalCents`, unearned future-bill
        // interest separately in `unearnedInterestPaidCents`, and any excess unapplied interest credit in `unusedInterestCreditCents`.
        if q.unabsorbable_int_credit > 0 {
            warnings.push(ServicingWarning {
                code: "INTEREST_CREDIT_EXCEEDS_BALANCE".into(),
                id: None,
                date: Some(snapshot.to_iso()),
                message: format!(
                    "Unapplied interest credit ({}¢) exceeds remaining principal and set-aside on snapshot date {}; {}¢ could not be applied against principal (record a cash refund if due).",
                    q.excess_int_credit + q.unabsorbable_int_credit,
                    snapshot.to_iso(),
                    q.unabsorbable_int_credit
                ),
            });
        }
        if q.excess_int_credit > 0 {
            unused_interest_credit_cents = checked_add_i64(
                unused_interest_credit_cents,
                q.excess_int_credit,
                "unusedInterestCreditCents",
            )?;
        }
        let pd = calc_per_diem(q.real_rem_prin)?;
        (
            q.real_rem_prin,
            q.total_unpaid_interest,
            q.payoff_total,
            pd,
            q.prepaid_overpayment,
            q.real_rem_prin,
            q.unearned_interest_paid,
        )
    };

    total_overpayment_cents = checked_add_i64(
        total_overpayment_cents,
        prepaid_overpayment_refund,
        "unallocatedOverpaymentCents",
    )?;

    // #145 Missing #4: Report settled rebate when closed early, else deduct unearned origination fee rebate from open payoff quote.
    let origination_fee_rebate_cents = if settled_origination_fee_rebate_cents > 0 {
        settled_origination_fee_rebate_cents
    } else {
        let raw_orig_rebate = if cancel_date_as_of.is_some() || amort_paid_off || payoff_quote_cents <= 0 {
            0i64
        } else {
            let all_due_y: Vec<Ymd> = bill_dates.iter().map(|&(_, d)| d).collect();
            let mat_opt = all_due_y.last().copied();
            calc_origination_fee_rebate(
                input.origination_fee_rebate_method,
                input.origination_fee_cents,
                start,
                mat_opt,
                &all_due_y,
                snapshot,
                input.rounding_mode,
            )?
        };
        let reb = raw_orig_rebate.min(payoff_quote_cents.max(0));
        if reb > 0 {
            payoff_quote_cents = (payoff_quote_cents - reb).max(0);
        }
        reb
    };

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
        remaining_principal == 0
            && set_aside_cents == 0
            && accrued_interest_to_snapshot_cents == 0
            && unpaid_fees_now == 0
    } else {
        payoff_quote_cents == 0 && set_aside_cents == 0 && unpaid_fees_now == 0
    };

    // Issue #135: Warn when a negative interestAdjustment lands after the loan is already paid off.
    if is_paid_in_full && cancel_date_as_of.is_none() {
        if let Some(po_d) = paid_off_date {
            for &(adj_d, _, adj) in &parsed_int_adjs {
                if adj.amount_cents < 0 && adj_d > po_d && adj_d <= snapshot {
                    warnings.push(ServicingWarning {
                        code: "POST_PAYOFF_INTEREST_CREDIT".into(),
                        id: Some(adj.id.clone()),
                        date: Some(adj_d.to_iso()),
                        message: format!(
                            "Negative interestAdjustment {} ({}¢) on {} occurred after paidOffDate {}; accounting interest credits after payoff do not create a cash refund (record a deposit refund instead).",
                            adj.id,
                            adj.amount_cents,
                            adj_d.to_iso(),
                            po_d.to_iso()
                        ),
                    });
                }
            }
        }
    }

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
                    closing_at_end_int_for_snap = closing_at_end_int;
                    (
                        np_p,
                        np_i - closing_at_end_int,
                        (accrued_interest_to_snapshot_cents - np_i).max(0),
                        Some(np_d.to_iso()),
                    )
                } else {
                    // Issue #69 Case 2 & #117: Do NOT include unpaid interest already inside `closing_unpaid_bills`
                    // (otherwise `opening` charges that interest twice!). Carry `NEXT_PAYMENTS` deferred interest in
                    // `unpaidInterestCents`, `NEXT_BILL` in `nextBillDeferredInterestCents`, and `AT_END` in
                    // `atEndDeferredInterestCents`.
                    let last_billed_idx = bill_dates
                        .iter()
                        .enumerate()
                        .rev()
                        .find(|(_, &(_, d))| d <= snapshot)
                        .map(|(i, _)| i);
                    let mut def_np = last_billed_idx.map_or(opening_deferred_int, |li| {
                        deferred_carried_after.get(li).copied().unwrap_or(0)
                    });
                    let mut def_nb = last_billed_idx.map_or(opening_next_bill_int, |li| {
                        next_bill_carried_after.get(li).copied().unwrap_or(0)
                    });
                    let mut def_ae = last_billed_idx.map_or(opening_at_end_int, |li| {
                        at_end_carried_after.get(li).copied().unwrap_or(0)
                    });
                    let mut future_prepaid_int: i64 = bills
                        .iter()
                        .zip(bill_dates.iter())
                        .filter(|(_, &(_, d))| d > snapshot)
                        .map(|(b, _)| b.paid_interest_cents)
                        .sum::<i64>()
                        .saturating_add(amort_io_overpaid_credit_final);
                    for bucket in [&mut def_np, &mut def_nb, &mut def_ae] {
                        if *bucket > 0 && future_prepaid_int > 0 {
                            let off = (*bucket).min(future_prepaid_int);
                            *bucket -= off;
                            future_prepaid_int -= off;
                        }
                    }
                    let mut billed_unpaid_int = checked_add_i64(
                        amort_opening_int_remaining,
                        def_np,
                        "closingBilledInt",
                    )?;
                    billed_unpaid_int = checked_sub_i64(
                        billed_unpaid_int,
                        amort_unapplied_int_credit_final,
                        "closingBilledInt",
                    )?;
                    closing_next_bill_int = def_nb;
                    closing_at_end_int_for_snap = checked_add_i64(
                        def_ae,
                        amort_fee_pushed_int_final,
                        "closingAtEndFeePushedInt",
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
                        - unpaid_bills_int_sum
                        - def_nb
                        - def_ae)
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

    let closing_io_left = if is_paid_in_full {
        0u32
    } else if let Some(fi) = first_future_bill_idx {
        is_io_bill.get(fi..).map(|sl| sl.iter().filter(|&&b| b).count() as u32).unwrap_or(0)
    } else {
        0u32
    };
    let closing_due_days = if active_freq_cell.get() == PaymentFrequency::SemiMonthly {
        Some(active_sm_pair)
    } else {
        None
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
        interest_only_periods_left: if closing_io_left > 0 { Some(closing_io_left) } else { None },
        due_days: closing_due_days,
        set_aside_cents: if is_paid_in_full { 0 } else { set_aside_cents },
        next_bill_deferred_interest_cents: if is_paid_in_full { 0 } else { closing_next_bill_int },
        at_end_deferred_interest_cents: if is_paid_in_full { 0 } else { closing_at_end_int_for_snap },
    };

    // Projected payoff date & final payment given current principal, set-aside, and remaining open scheduled bills (#60, #75.2, #83, #96, #108)
    let unpaid_future_bills: Vec<(&ServicingBill, Ymd)> = bills
        .iter()
        .zip(bill_dates.iter())
        .filter(|(b, &(_, d))| d > snapshot && b.remaining_due_cents > 0)
        .map(|(b, &(_, d))| (b, d))
        .collect();
    let mob_period_by_days_proj = input.partial_months.period_length_is_by_days();
    let last_bill_no_proj = bills.last().map_or(0, |b| b.bill_no);
    let proj_skip_rule_of = |b: &ServicingBill| {
        (b.bill_no < last_bill_no_proj && b.total_due_cents == 0 && skipped_set.borrow().contains(&b.bill_no))
            .then(|| {
                skip_interest_rule_by_period
                    .get(&b.bill_no)
                    .copied()
                    .unwrap_or(SkipInterestRule::NextPayments)
            })
    };
    // `due_paid`: false = bills already due stay unpaid until the end (summary, #75);
    // true = bills already due are paid on `snapshot` (bill list, #108: open bills add up to exact payoff).
    // Payoff date, final payment, number of payments, and the interest and the fees in the final payment.
    type Forecast = (Option<String>, Option<i64>, u32, i64, i64);
    let project = |due_paid: bool| -> Result<Forecast, String> {
        let mut proj_final_period_int: i64 = 0;
        let mut proj_final_fees: i64 = 0;
        let (proj_date_res, proj_final_res, proj_count_res) = if is_paid_in_full {
            (paid_off_date.map(|d| d.to_iso()), Some(0), 0u32)
        } else if remaining_principal <= 0 && set_aside_cents <= 0 {
            let next_d = unpaid_future_bills
                .first()
                .map(|(b, _)| b.due_date.clone())
                .unwrap_or_else(|| snapshot.to_iso());
            proj_final_period_int = accrued_interest_to_snapshot_cents;
            // For the bill list: what is left once bills already due are paid (nothing when they cover payoff, #127).
            let due_now: i64 = if due_paid {
                bills
                    .iter()
                    .zip(bill_dates.iter())
                    .filter(|(_, &(_, d))| d <= snapshot)
                    .map(|(b, _)| b.remaining_due_cents)
                    .sum()
            } else {
                0
            };
            let left = (payoff_quote_cents - due_now).max(0);
            proj_final_fees = unpaid_fees_now.min(left);
            if due_paid && left == 0 {
                (None, None, 0)
            } else {
                (Some(next_d), Some(left), if left > 0 { 1 } else { 0 })
            }
        } else {
            let is_amort = input.billing_model == BillingModel::Amortized;
            let mut proj_prin = remaining_principal;
            let mut proj_set_aside = set_aside_cents;
            let mut proj_amort_near_payoff = amort_post_near_payoff_final.is_some();
            let amort_sched_mode = is_amort && !proj_amort_near_payoff;
            let mut proj_fees = if amort_sched_mode { 0 } else { unpaid_fees_now };
            let mut proj_dated_fees = if amort_sched_mode {
                dated_fees
                    .iter()
                    .filter(|df| {
                        df.effective_date <= snapshot
                            && df.waived_date.is_none_or(|w| snapshot < w)
                    })
                    .map(|df| (df.amount_cents - df.paid_cents).max(0))
                    .sum()
            } else {
                0
            };
            let mut proj_open_bill_fees = if amort_sched_mode {
                bills
                    .iter()
                    .zip(bill_dates.iter())
                    .filter(|(b, &(_, d))| d <= snapshot && b.remaining_due_cents > 0)
                    .map(|(b, _)| (b.scheduled_fees_cents - b.paid_fees_cents).max(0))
                    .sum()
            } else {
                0
            };
            let mut proj_closed_bill_fees = if amort_sched_mode {
                bills
                    .iter()
                    .filter(|b| b.remaining_due_cents == 0)
                    .map(|b| (b.scheduled_fees_cents - b.paid_fees_cents).max(0))
                    .sum()
            } else {
                0
            };
            let mut proj_opening_int = if amort_sched_mode {
                amort_opening_int_remaining.max(0)
            } else {
                0
            };
            let mut proj_int_credit = if amort_sched_mode {
                amort_unapplied_int_credit_final.max(0)
            } else {
                0
            };
            let proj_closed_bill_int: i64 = if amort_sched_mode {
                bills
                    .iter()
                    .filter(|b| b.remaining_due_cents == 0)
                    .map(|b| (b.scheduled_interest_cents - b.paid_interest_cents).max(0))
                    .sum()
            } else {
                0
            };
            let proj_buckets: Vec<&str> = if amort_sched_mode
                && input.allocation_strategy == AllocationStrategy::CustomOrder
                && !default_waterfall.is_empty()
            {
                default_waterfall.iter().map(|s| s.as_str()).collect()
            } else {
                vec!["FEES", "INTEREST", "PRINCIPAL"]
            };
            let proj_fees_first = proj_buckets.first() == Some(&"FEES");
            let proj_has_fees = proj_buckets.contains(&"FEES");
            let proj_has_int = proj_buckets.contains(&"INTEREST");
            let mut proj_cursor = if input.billing_model == BillingModel::MonthlyOnBalance {
                mob_closing_last_assessed.unwrap_or(snapshot)
            } else {
                snapshot
            };
            let mut proj_int = if input.billing_model == BillingModel::MonthlyOnBalance {
                // Below zero: interest forgiven in advance, a credit against the interest to come.
                checked_add_i64(mob_closing_billed_unpaid_interest, closing_next_bill_int, "projMobInt")?
            } else if amort_sched_mode {
                bills
                    .iter()
                    .zip(bill_dates.iter())
                    .filter(|(b, &(_, d))| d <= snapshot && b.remaining_due_cents > 0)
                    .map(|(b, _)| (b.scheduled_interest_cents - b.paid_interest_cents).max(0))
                    .sum()
            } else if is_amort {
                // `AT_END` interest waits for the final payment rather than the next regular payment (#108).
                (accrued_interest_to_snapshot_cents - closing_at_end_int).max(0)
            } else {
                dsi_unpaid_interest - closing_at_end_int
            };
            let mut proj_end = if amort_sched_mode {
                checked_add_i64(
                    checked_add_i64(closing_at_end_int, proj_closed_bill_int, "projAmortClosedInt")?,
                    amort_fee_pushed_int_final,
                    "projAmortFeePushedInt",
                )?
            } else {
                closing_at_end_int
            };
            // Daily and monthly payments follow the loan's own order.
            let pay_order: Vec<&str> = if !is_amort
                && input.allocation_strategy == AllocationStrategy::CustomOrder
                && !default_waterfall.is_empty()
            {
                default_waterfall.iter().map(|s| s.as_str()).collect()
            } else {
                vec!["FEES", "INTEREST", "PRINCIPAL"]
            };
            let pay = |mut rem: i64, fees: &mut i64, int: &mut i64, prin: &mut i64, aside: &mut i64, end: &mut i64| {
                for bucket in &pay_order {
                    let owed: &mut [&mut i64] = match *bucket {
                        "FEES" => &mut [&mut *fees],
                        "INTEREST" => &mut [&mut *int],
                        _ => &mut [&mut *prin, &mut *aside],
                    };
                    for o in owed.iter_mut() {
                        let part = rem.min((**o).max(0));
                        **o -= part;
                        rem -= part;
                    }
                }
                *end -= rem.min(*end);
            };
            // The fee of a bill to come is owed once the bill opens (`AMORTIZED`: comes due).
            let mut fees_to_come = bills
                .iter()
                .zip(bill_dates.iter())
                .filter(|(_, &(_, d))| d > snapshot)
                .map(|(b, &(open, d))| {
                    let fee = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
                    (if is_amort { d } else { open }, d, fee)
                })
                .peekable();
            let mut pay_now_initial = 0i64;
            let mob_prin_before_due_paid = proj_prin;
            let mut mob_due_paid_prin = 0i64;
            #[allow(clippy::too_many_arguments)]
            let amort_apply_regular = |amt: i64,
                                       mut b_f_rem: i64,
                                       mut b_i_rem: i64,
                                       mut b_p_rem: i64,
                                       p_dated_fees: &mut i64,
                                       p_open_fees: &mut i64,
                                       p_closed_fees: &mut i64,
                                       p_opening_int: &mut i64,
                                       p_int_credit: &mut i64,
                                       p_int: &mut i64,
                                       p_end: &mut i64,
                                       p_prin: &mut i64,
                                       p_set_aside: &mut i64,
                                       is_future_bill: bool| {
                let mut rem = amt;
                let mut pf_dated = 0i64;
                if proj_fees_first {
                    pf_dated = rem.min(*p_dated_fees);
                    rem -= pf_dated;
                    *p_dated_fees -= pf_dated;
                }
                if proj_has_int && *p_opening_int > 0 && rem > 0 {
                    let pi_open = rem.min(*p_opening_int);
                    rem -= pi_open;
                    *p_opening_int -= pi_open;
                }
                if *p_int_credit > 0 {
                    let cr = (*p_int_credit).min(b_i_rem);
                    b_i_rem -= cr;
                    if !is_future_bill {
                        *p_int = (*p_int - cr).max(0);
                    }
                    b_p_rem += cr;
                    *p_int_credit -= cr;
                }
                let mut bill_inst_rem = amt;
                for &bucket in &proj_buckets {
                    match bucket {
                        "FEES" => {
                            let pf = rem.min(b_f_rem);
                            rem -= pf;
                            b_f_rem -= pf;
                            if !is_future_bill {
                                *p_open_fees = (*p_open_fees - pf).max(0);
                            }
                            bill_inst_rem = (bill_inst_rem - pf).max(0);
                        }
                        "INTEREST" => {
                            let cap = if input.fees_count_toward_delinquency {
                                b_i_rem
                            } else {
                                b_i_rem.min(bill_inst_rem)
                            };
                            let pi = rem.min(cap);
                            rem -= pi;
                            b_i_rem -= pi;
                            if !is_future_bill {
                                *p_int = (*p_int - pi).max(0);
                            }
                            bill_inst_rem = (bill_inst_rem - pi).max(0);
                        }
                        "PRINCIPAL" => {
                            let cap = if input.fees_count_toward_delinquency {
                                b_p_rem
                            } else {
                                b_p_rem.min(bill_inst_rem)
                            };
                            let pp = rem.min(cap);
                            rem -= pp;
                            b_p_rem -= pp;
                            *p_set_aside -= (pp - *p_prin).clamp(0, *p_set_aside);
                            *p_prin = (*p_prin - pp).max(0);
                            bill_inst_rem = (bill_inst_rem - pp).max(0);
                        }
                        _ => {}
                    }
                }
                if pf_dated > 0 && !input.fees_count_toward_delinquency {
                    let take = pf_dated.min(amt);
                    let ci = take.min(b_i_rem);
                    b_i_rem -= ci;
                    if !is_future_bill {
                        *p_int = (*p_int - ci).max(0);
                    }
                    // Retain pushed-out interest so the final bill still collects it (#119.2).
                    *p_end += ci;
                }
                if b_i_rem > 0 {
                    if !is_future_bill {
                        *p_int = (*p_int - b_i_rem).max(0);
                    }
                    *p_end += b_i_rem;
                }
                if b_f_rem > 0 {
                    if !is_future_bill {
                        *p_open_fees = (*p_open_fees - b_f_rem).max(0);
                    }
                    *p_closed_fees += b_f_rem;
                }
                if rem > 0 && input.convert_excess_to_principal {
                    let ex = rem.min(*p_prin);
                    rem -= ex;
                    *p_prin -= ex;
                }
                if !proj_fees_first && rem > 0 && proj_has_fees {
                    let pf2 = rem.min(*p_dated_fees);
                    *p_dated_fees -= pf2;
                }
            };
            if due_paid && amort_sched_mode {
                let due_open: Vec<(i64, i64, i64, i64)> = bills
                    .iter()
                    .zip(bill_dates.iter())
                    .filter(|(b, &(_, d))| d <= snapshot && b.remaining_due_cents > 0)
                    .map(|(b, _)| {
                        (
                            b.remaining_due_cents,
                            (b.scheduled_fees_cents - b.paid_fees_cents).max(0),
                            (b.scheduled_interest_cents - b.paid_interest_cents).max(0),
                            (b.scheduled_principal_cents - b.paid_principal_cents).max(0),
                        )
                    })
                    .collect();
                let def_at_snap = bills
                    .iter()
                    .zip(bill_dates.iter())
                    .enumerate()
                    .rev()
                    .find(|(_, (_, &(_, bd)))| bd <= snapshot)
                    .map(|(idx, _)| {
                        deferred_carried_after.get(idx).copied().unwrap_or(0)
                            + next_bill_carried_after.get(idx).copied().unwrap_or(0)
                            + at_end_carried_after.get(idx).copied().unwrap_or(0)
                    })
                    .unwrap_or(opening_deferred_int + opening_next_bill_int + opening_at_end_int);
                let unearned_after_snap: i64 = bills
                    .iter()
                    .zip(bill_dates.iter())
                    .filter(|(_, &(_, bd))| bd > snapshot)
                    .map(|(bb, _)| bb.paid_interest_cents)
                    .sum::<i64>()
                    .saturating_add(amort_io_overpaid_credit_final);
                for (amt, b_f_rem, b_i_rem, b_p_rem) in due_open {
                    pay_now_initial += amt;
                    if proj_amort_near_payoff {
                        let mut rem = amt;
                        for owed in [
                            &mut proj_fees,
                            &mut proj_int,
                            &mut proj_prin,
                            &mut proj_set_aside,
                            &mut proj_end,
                        ] {
                            let part = rem.min(*owed);
                            *owed -= part;
                            rem -= part;
                        }
                        continue;
                    }
                    let def_off = def_at_snap.min(unearned_after_snap);
                    let excess_prepaid = unearned_after_snap - def_off;
                    let raw_int_signed =
                        proj_int + proj_opening_int + proj_end + (def_at_snap - def_off) - proj_int_credit;
                    let raw_int_all = raw_int_signed.max(0);
                    let excess_cr = (-raw_int_signed).max(0);
                    let all_fees_now = proj_dated_fees + proj_open_bill_fees + proj_closed_bill_fees;
                    let gross_owed = proj_prin + proj_set_aside + all_fees_now + raw_int_all;
                    let amort_payoff_pre = (gross_owed - excess_prepaid).max(0);
                    let applied_cr = excess_cr.min((amort_payoff_pre - all_fees_now).max(0));
                    let amort_payoff_now = (amort_payoff_pre - applied_cr).max(0);
                    let eff_rem_prin_now = (proj_prin - excess_prepaid).max(0);
                    if amort_payoff_now > 0 && amt >= amort_payoff_now {
                        proj_prin = 0;
                        proj_set_aside = 0;
                        proj_fees = 0;
                        proj_dated_fees = 0;
                        proj_open_bill_fees = 0;
                        proj_closed_bill_fees = 0;
                        proj_int = 0;
                        proj_opening_int = 0;
                        proj_end = 0;
                        proj_int_credit = 0;
                        break;
                    } else if eff_rem_prin_now > 0 && amt >= eff_rem_prin_now {
                        let mut rem = amt;
                        let mut fees_left = all_fees_now;
                        let mut int_left = (raw_int_all - excess_prepaid).max(0);
                        // `AT_END` interest comes after principal and set-aside and bears no interest (#128).
                        let mut end_left = bill_dates
                            .iter()
                            .rposition(|&(_, bd)| bd <= snapshot)
                            .map_or(opening_at_end_int, |li| at_end_carried_after.get(li).copied().unwrap_or(0))
                            .min(int_left);
                        int_left -= end_left;
                        for owed in [
                            &mut fees_left,
                            &mut int_left,
                            &mut proj_prin,
                            &mut proj_set_aside,
                            &mut end_left,
                        ] {
                            let part = rem.min(*owed);
                            *owed -= part;
                            rem -= part;
                        }
                        proj_fees = fees_left;
                        proj_dated_fees = 0;
                        proj_open_bill_fees = 0;
                        proj_closed_bill_fees = 0;
                        proj_int = int_left;
                        proj_opening_int = 0;
                        proj_end = end_left;
                        proj_int_credit = 0;
                        proj_amort_near_payoff = true;
                        proj_cursor = snapshot;
                    } else {
                        amort_apply_regular(
                            amt,
                            b_f_rem,
                            b_i_rem,
                            b_p_rem,
                            &mut proj_dated_fees,
                            &mut proj_open_bill_fees,
                            &mut proj_closed_bill_fees,
                            &mut proj_opening_int,
                            &mut proj_int_credit,
                            &mut proj_int,
                            &mut proj_end,
                            &mut proj_prin,
                            &mut proj_set_aside,
                            false,
                        );
                    }
                }
            } else if due_paid {
                let pay_now: i64 = bills
                    .iter()
                    .zip(bill_dates.iter())
                    .filter(|(_, &(_, d))| d <= snapshot)
                    .map(|(b, _)| b.remaining_due_cents)
                    .sum();
                pay_now_initial = pay_now;
                if pay_now > 0 && pay_now < payoff_quote_cents {
                    while let Some((_, _, fee)) = fees_to_come.next_if(|&(from, ..)| from <= snapshot) {
                        proj_fees = checked_add_i64(proj_fees, fee, "projFees")?;
                    }
                }
                if input.billing_model == BillingModel::MonthlyOnBalance
                    && pay_now > 0
                    && snapshot > proj_cursor
                    && proj_prin > 0
                    && cash_to_clear_principal(
                        &["FEES", "INTEREST", "PRINCIPAL"],
                        proj_fees,
                        proj_int,
                        checked_add_i64(proj_prin, proj_set_aside, "projMobClearPrin")?,
                    )
                    .is_some_and(|need| pay_now >= need)
                {
                    proj_int = checked_add_i64(
                        proj_int,
                        mob_closing_stub_interest,
                        "projMobDuePaidStub",
                    )?;
                    proj_cursor = snapshot;
                }
                if input.billing_model == BillingModel::Amortized
                    && !proj_amort_near_payoff
                    && proj_prin > 0
                    && pay_now >= proj_prin
                    && pay_now < proj_fees + proj_int + proj_prin
                {
                    proj_amort_near_payoff = true;
                    proj_cursor = snapshot;
                }
                pay(pay_now, &mut proj_fees, &mut proj_int, &mut proj_prin, &mut proj_set_aside, &mut proj_end);
                mob_due_paid_prin = mob_prin_before_due_paid - proj_prin;
            }
            // A past-due payment applied on `snapshot` terminates the current PER_PAYMENT DSI stretch (#108).
            let mut proj_dsi_carry = if due_paid && pay_now_initial > 0 {
                None
            } else {
                dsi_closing_carry
            };
            // On non-additive THIRTY_360_US with PER_PAYMENT DSI and no payment on `snapshot`,
            // continue straight from the unsplit stretch origin so Feb EOM / 31st never adds a phantom day (#108).
            if input.billing_model == BillingModel::DailySimpleInterest
                && input.interest_rounding_rule == DsiInterestRoundingRule::PerPayment
                && input.convention == DayCountConvention::Thirty360Us
                && !(due_paid && pay_now_initial > 0)
            {
                if let Some((orig_d, orig_ui)) = dsi_closing_stretch_origin {
                    proj_cursor = orig_d;
                    proj_int = orig_ui;
                    proj_dsi_carry = None;
                }
            }
            // Issue #145 Small #4 & #17: In AMORTIZED post-near-payoff mode, continue from `np_d`
            // without splitting the stub at `snapshot` so projected due bills never drift by 1¢.
            if input.billing_model == BillingModel::Amortized && !(due_paid && pay_now_initial > 0) {
                if let Some((np_d, _, np_int)) = amort_post_near_payoff_final {
                    proj_cursor = np_d;
                    proj_int = (np_int - closing_at_end_int).max(0);
                }
            }
            let mut proj_wbp_state = dsi_wbp_closing_state.clone();
            let proj_wbp_due_dates: Vec<Ymd> = bill_dates.iter().map(|&(_, d)| d).collect();
            let mut proj_count = 0u32;
            let mut proj_date: Option<String> = None;
            let mut proj_final: Option<i64> = None;
            // Include future skipped bills (for interest rule) and all future MOB bills (even prepaid $0 bills,
            // because MOB still assesses interest on their due dates!) (#108, #69).
            struct FutureProjItem {
                bill_idx: usize,
                due_d: Ymd,
                pmt_c: i64,
                anc: u8,
                sched_rem_f: i64,
                sched_rem_i: i64,
                sched_rem_p: i64,
                skip: Option<SkipInterestRule>,
            }
            let future_sched: Vec<FutureProjItem> = bills
                .iter()
                .zip(bill_dates.iter())
                .enumerate()
                .filter(|(_, (b, &(_, d)))| {
                    d > snapshot
                        && (b.remaining_due_cents > 0
                            || proj_skip_rule_of(b).is_some()
                            || (input.billing_model == BillingModel::MonthlyOnBalance
                                && (b.total_due_cents > 0
                                    || (reopened_on_any.is_some() && b.opening_balance_cents > 0))
                                && d > mob_closing_last_assessed.unwrap_or(snapshot)))
                })
                .map(|(idx, (b, &(_, d)))| FutureProjItem {
                    bill_idx: idx,
                    due_d: d,
                    pmt_c: b.remaining_due_cents,
                    anc: period_anchor_days
                        .get(idx)
                        .copied()
                        .unwrap_or(effective_first_anchor),
                    sched_rem_f: (b.scheduled_fees_cents - b.paid_fees_cents).max(0),
                    sched_rem_i: (b.scheduled_interest_cents - b.paid_interest_cents).max(0),
                    sched_rem_p: (b.scheduled_principal_cents - b.paid_principal_cents).max(0),
                    skip: proj_skip_rule_of(b),
                })
                .collect();
            // A skipped bill after it never collects what is left.
            let last_sched_idx = future_sched.iter().rposition(|f| f.skip.is_none()).unwrap_or(0);
            for (i, item) in future_sched.iter().enumerate() {
                let &FutureProjItem {
                    bill_idx,
                    due_d,
                    pmt_c,
                    anc,
                    sched_rem_f,
                    sched_rem_i,
                    sched_rem_p,
                    skip,
                } = item;
                if proj_prin <= 0
                    && proj_set_aside <= 0
                    && proj_int <= 0
                    && proj_fees <= 0
                    && proj_end <= 0
                    && proj_opening_int <= 0
                    && proj_dated_fees <= 0
                    && proj_open_bill_fees <= 0
                    && proj_closed_bill_fees <= 0
                {
                    break;
                }
                let anc_opt = if use_anchor_for_conv { Some(anc) } else { None };
                // Daily interest runs straight through a skipped due date: THIRTY_360_US days don't add up when split there.
                if input.billing_model == BillingModel::DailySimpleInterest
                    && input.interest_rounding_rule == DsiInterestRoundingRule::PerPayment
                    && matches!(skip, Some(SkipInterestRule::NextPayments | SkipInterestRule::NextBill))
                {
                    continue;
                }
                let pf = period_freqs_cell
                    .borrow()
                    .get(bill_idx)
                    .copied()
                    .unwrap_or(active_freq_cell.get());
                let pf_ppy = pf.periods_per_year_u32();
                let period_int = if input.billing_model == BillingModel::Amortized
                    && !proj_amort_near_payoff
                {
                    sched_rem_i
                } else if input.billing_model == BillingModel::Amortized {
                    if due_d > proj_cursor && proj_prin > 0 {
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
                            pf_ppy,
                            None,
                            None,
                        )?
                        .0
                    } else {
                        0
                    }
                } else if input.billing_model == BillingModel::MonthlyOnBalance {
                    if proj_prin <= 0 || due_d <= proj_cursor {
                        0
                    } else {
                        let (has_mid_split, rate_m, eff_rates) = mob_period_rate_plan(
                            &rate_timeline,
                            &rate_overrides_m,
                            effective_base_rate_m,
                            proj_cursor,
                            due_d,
                            mob_period_by_days_proj,
                            None,
                        );
                        let is_whole_standard = pf.is_whole_period(
                            proj_cursor,
                            due_d,
                            anc,
                            active_sm_pair,
                        );
                        let mut mob_i0_mods: Vec<(Ymd, i64)> = if i == 0 && snapshot > proj_cursor && snapshot < due_d {
                            let mut v: Vec<(Ymd, i64)> = principal_moves
                                .borrow()
                                .iter()
                                .copied()
                                .filter(|&(d, a)| a != 0 && d > proj_cursor && d <= snapshot)
                                .collect();
                            if due_paid && mob_due_paid_prin > 0 && input.partial_months.extra_principal_is_by_days() {
                                v.push((snapshot, -mob_due_paid_prin));
                            }
                            v.sort_by_key(|&(d, _)| d);
                            v
                        } else {
                            Vec::new()
                        };
                        if !mob_i0_mods.is_empty() {
                            let delta_sum: i64 = mob_i0_mods.iter().map(|&(_, a)| a).sum();
                            let mut seg_prin = (proj_prin - delta_sum).max(0);
                            let mut seg_cur = proj_cursor;
                            let mut seg_tot = 0i64;
                            for (md, amt) in mob_i0_mods.drain(..).chain(std::iter::once((due_d, 0))) {
                                if md > seg_cur && seg_prin > 0 {
                                    let (part, _) = accrue_across_rates_and_anchors(
                                        seg_prin,
                                        seg_cur,
                                        md,
                                        rate_m,
                                        &eff_rates,
                                        input.convention,
                                        input.rounding_mode,
                                        anc_opt,
                                        &anchor_schedule,
                                        pf_ppy,
                                        None,
                                        None,
                                    )?;
                                    seg_tot = checked_add_i64(seg_tot, part, "projMobSplitInt")?;
                                }
                                seg_cur = md;
                                seg_prin = checked_add_i64(seg_prin, amt, "projMobSplitPrin")?.max(0);
                            }
                            seg_tot
                        } else if (has_mid_split || (mob_period_by_days_proj && !is_whole_standard))
                            && due_d > proj_cursor
                        {
                            accrue_across_rates_and_anchors(
                                proj_prin,
                                proj_cursor,
                                due_d,
                                rate_m,
                                &eff_rates,
                                input.convention,
                                input.rounding_mode,
                                anc_opt,
                                &anchor_schedule,
                                pf_ppy,
                                None,
                                None,
                            )?
                            .0
                        } else {
                            let num = (proj_prin as i128).saturating_mul(rate_m as i128);
                            let den = (pf_ppy as i128) * 1_000_000i128;
                            i128_to_i64_checked(
                                round_rational(num, den, input.rounding_mode),
                                "projMobInt",
                            )?
                        }
                    }
                } else if due_d > proj_cursor && proj_prin > 0 {
                    if input.interest_rounding_rule == DsiInterestRoundingRule::WithinBillingPeriod {
                        let wbp = proj_wbp_state.get_or_insert_with(WithinBillingPeriodAccrual::new);
                        let (acc, _) = accrue_within_billing_period(
                            proj_prin,
                            proj_cursor,
                            due_d,
                            effective_base_rate_m,
                            &rate_overrides_m,
                            input.convention,
                            input.rounding_mode,
                            anc,
                            &anchor_schedule,
                            pf_ppy,
                            &proj_wbp_due_dates,
                            wbp,
                            None,
                            None,
                        )?;
                        acc
                    } else {
                        let carry_in = proj_dsi_carry.take();
                        let (acc, _, carry_out) = accrue_across_rates_and_anchors_with_carry(
                            proj_prin,
                            proj_cursor,
                            due_d,
                            effective_base_rate_m,
                            &rate_overrides_m,
                            input.convention,
                            input.rounding_mode,
                            anc_opt,
                            &anchor_schedule,
                            pf_ppy,
                            carry_in,
                            None,
                            None,
                        )?;
                        // No payment on a skipped due date: the exact fraction runs on to the next bill (#123).
                        if matches!(
                            skip,
                            Some(SkipInterestRule::NextPayments | SkipInterestRule::NextBill)
                        ) {
                            proj_dsi_carry = carry_out;
                        }
                        acc
                    }
                } else {
                    0
                };
                if let Some(rule) = skip {
                    match rule {
                        SkipInterestRule::Waived => {}
                        SkipInterestRule::AtEnd => {
                            proj_end = checked_add_i64(proj_end, period_int, "projAtEndInt")?;
                        }
                        _ => {
                            proj_int = checked_add_i64(proj_int, period_int, "projInt")?;
                        }
                    }
                    proj_cursor = due_d;
                    continue;
                }
                let mut fees_not_due = 0i64;
                while let Some((_, d, fee)) = fees_to_come.next_if(|&(from, ..)| from <= due_d) {
                    if !is_amort || proj_amort_near_payoff {
                        proj_fees = checked_add_i64(proj_fees, fee, "projFees")?;
                        fees_not_due += if d > due_d { fee } else { 0 };
                    }
                }
                if is_amort && !proj_amort_near_payoff {
                    let def_at = deferred_carried_after.get(bill_idx).copied().unwrap_or(0)
                        + next_bill_carried_after.get(bill_idx).copied().unwrap_or(0)
                        + at_end_carried_after.get(bill_idx).copied().unwrap_or(0);
                    let unearned_after: i64 = bills
                        .iter()
                        .zip(bill_dates.iter())
                        .filter(|(_, &(_, bd))| bd > due_d)
                        .map(|(bb, _)| bb.paid_interest_cents)
                        .sum::<i64>()
                        .saturating_add(amort_io_overpaid_credit_final);
                    let offset = def_at.min(unearned_after);
                    let def_rem = def_at - offset;
                    let excess_prepaid = unearned_after - offset;
                    let raw_int_signed =
                        proj_int + period_int + proj_opening_int + proj_end + def_rem - proj_int_credit;
                    let raw_int_all = raw_int_signed.max(0);
                    let excess_cr = (-raw_int_signed).max(0);
                    let all_fees = proj_dated_fees
                        + proj_open_bill_fees
                        + proj_closed_bill_fees
                        + sched_rem_f;
                    let gross_needed = proj_prin + proj_set_aside + all_fees + raw_int_all;
                    let total_needed_pre = (gross_needed - excess_prepaid).max(0);
                    let applied_cr = excess_cr.min((total_needed_pre - all_fees).max(0));
                    let total_needed = (total_needed_pre - applied_cr).max(0);
                    let eff_rem_prin = (proj_prin - excess_prepaid).max(0);
                    // Pay each future open bill's exact listed `remaining_due_cents` (`pmt_c`): nothing on a bill already paid (#81, #108, #119).
                    let eff_pmt_c = pmt_c;
                    proj_count += 1;
                    proj_date = Some(due_d.to_iso());
                    if i == last_sched_idx || eff_pmt_c >= total_needed {
                        proj_final = Some(total_needed);
                        proj_final_period_int = (raw_int_all - excess_prepaid).max(0);
                        proj_final_fees = all_fees;
                        break;
                    } else if eff_rem_prin > 0 && eff_pmt_c >= eff_rem_prin + proj_set_aside {
                        let mut rem = eff_pmt_c;
                        let mut fees_left = all_fees;
                        let mut int_left = (raw_int_all - excess_prepaid).max(0);
                        // `AT_END` interest comes after principal and set-aside and bears no interest (#128).
                        let mut end_left = at_end_carried_after.get(bill_idx).copied().unwrap_or(0).min(int_left);
                        int_left -= end_left;
                        for owed in [
                            &mut fees_left,
                            &mut int_left,
                            &mut proj_prin,
                            &mut proj_set_aside,
                            &mut end_left,
                        ] {
                            let part = rem.min(*owed);
                            *owed -= part;
                            rem -= part;
                        }
                        proj_fees = fees_left;
                        proj_dated_fees = 0;
                        proj_open_bill_fees = 0;
                        proj_closed_bill_fees = 0;
                        proj_int = int_left;
                        proj_opening_int = 0;
                        proj_end = end_left;
                        proj_int_credit = 0;
                        proj_amort_near_payoff = true;
                        proj_final = Some(eff_pmt_c);
                        proj_cursor = due_d;
                    } else {
                        amort_apply_regular(
                            eff_pmt_c,
                            sched_rem_f,
                            sched_rem_i,
                            sched_rem_p,
                            &mut proj_dated_fees,
                            &mut proj_open_bill_fees,
                            &mut proj_closed_bill_fees,
                            &mut proj_opening_int,
                            &mut proj_int_credit,
                            &mut proj_int,
                            &mut proj_end,
                            &mut proj_prin,
                            &mut proj_set_aside,
                            true,
                        );
                        proj_final = Some(eff_pmt_c);
                        proj_cursor = due_d;
                    }
                    continue;
                }
                proj_int = checked_add_i64(proj_int, period_int, "projInt")?;
                let total_prin_need = checked_add_i64(proj_prin, proj_set_aside, "projNeed")?;
                let fees_needed = (proj_fees - fees_not_due).max(0);
                let net_int_with_end = checked_add_i64(proj_int, proj_end, "projNeed")?;
                let excess_cr = (-net_int_with_end).max(0).min(total_prin_need);
                let total_needed = checked_add_i64(
                    checked_add_i64(total_prin_need - excess_cr, net_int_with_end.max(0), "projNeed")?,
                    fees_needed,
                    "projNeed",
                )?;
                // Pay each future open bill's exact listed `remaining_due_cents` (`pmt_c`): nothing on a bill already paid (#81, #108, #119).
                let eff_pmt_c = pmt_c;
                proj_count += 1;
                proj_date = Some(due_d.to_iso());
                if i == last_sched_idx || eff_pmt_c >= total_needed {
                    proj_final = Some(total_needed);
                    proj_final_period_int = proj_int.max(0) + proj_end;
                    proj_final_fees = fees_needed;
                    break;
                } else {
                    pay(eff_pmt_c, &mut proj_fees, &mut proj_int, &mut proj_prin, &mut proj_set_aside, &mut proj_end);
                    proj_final = Some(eff_pmt_c);
                    proj_cursor = due_d;
                }
            }
            // In `MOB`, a trailing prepaid bill (`pmt_c == 0`) must never become `proj_date` if there is
            // no unpaid balance left; the loop guard handles that automatically.
            (proj_date, proj_final, proj_count)
        };
        Ok((
            proj_date_res,
            proj_final_res,
            proj_count_res,
            proj_final_period_int,
            proj_final_fees,
        ))
    };
    let (
        projected_payoff_date,
        projected_final_payment_cents,
        projected_remaining_payments,
    ) = if skip_projection {
        (None, None, 0u32)
    } else {
        let (
            projected_payoff_date,
            projected_final_payment_cents,
            projected_remaining_payments,
            _,
            _,
        ) = project(false)?;
        let (list_payoff_date, list_final_cents, list_proj_count, list_final_int, list_final_fees) = project(true)?;

        // The fee and the paid fee of every bill (the loop below holds `bills` mutably).
        let bill_fees: Vec<(i64, i64)> =
            bills.iter().map(|b| (b.scheduled_fees_cents, b.paid_fees_cents)).collect();

        // Issue #67 & #108: Adjust open bills so paying every open bill as listed closes the loan at exact $0.00
        // (nothing left owed and nothing overpaid) across all models and payment histories.
        if !is_paid_in_full && payoff_quote_cents > 0 && cancel_date_as_of.is_none() {
            let proj_po_ymd = list_payoff_date.as_deref().and_then(Ymd::parse);
            // Fees paid out of the other bills' payments leave that much more principal for the last bill `last`.
            let principal_moved_by_fees = |last: Ymd, last_fees: i64| -> i64 {
                let mut fees = total_paid_fees + unpaid_fees_now - last_fees;
                for (&(fee, paid), &(_, d)) in bill_fees.iter().zip(bill_dates.iter()) {
                    if d > snapshot && d <= last {
                        fees += (fee - paid).max(0);
                    }
                    if d < last && input.fees_count_toward_delinquency {
                        fees -= fee;
                    }
                }
                fees.max(0)
            };
            // 1. If there is no past due and an open unpaid bill on `due == snapshot` exceeds today's payoff
            //    (or is the final nonzero bill and differs from payoff), align it and clear trailing unpaid bills.
            let last_nonzero_due = bills
                .iter()
                .zip(bill_dates.iter())
                .rev()
                .find(|(b, _)| b.total_due_cents > 0)
                .map(|(_, &(_, d))| d);
            let mut capped_on_snapshot = false;
            if total_past_due_cents == 0 {
                for (b, &(_, d)) in bills.iter_mut().zip(bill_dates.iter()) {
                    let is_last_nz = last_nonzero_due == Some(d);
                    if d == snapshot
                        && b.total_paid_cents == 0
                        && (b.remaining_due_cents > payoff_quote_cents
                            || (is_last_nz && b.remaining_due_cents != payoff_quote_cents))
                    {
                        let old_si = b.scheduled_interest_cents;
                        let cap = payoff_quote_cents;
                        let fees = unpaid_fees_now.min(cap);
                        let kept_sp = b.scheduled_principal_cents + principal_moved_by_fees(d, fees);
                        let int = accrued_interest_to_snapshot_cents.min(cap - fees);
                        let extra_is_int = cap - fees - kept_sp;
                        let new_si = if cap > b.total_due_cents && extra_is_int >= old_si.min(int) {
                            extra_is_int
                        } else {
                            int
                        };
                        let new_sp = (cap - fees - new_si).max(0);
                        b.scheduled_interest_cents = new_si;
                        b.scheduled_principal_cents = new_sp;
                        b.total_due_cents = cap;
                        b.remaining_due_cents = cap;
                        b.closing_balance_cents = 0;
                        total_scheduled_interest_cents =
                            (total_scheduled_interest_cents - old_si + new_si).max(0);
                        capped_on_snapshot = true;
                    } else if capped_on_snapshot
                        && d > snapshot
                        && b.total_paid_cents == 0
                        && b.total_due_cents > 0
                    {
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
            // 1b. If open due bills (`d <= snapshot`) already cover the entire payoff, zero trailing unpaid future bills
            //     and trim any excess past-due amount above `payoff_quote_cents`.
            if !capped_on_snapshot && list_proj_count == 0 && list_payoff_date.is_none() {
                for (b, &(_, d)) in bills.iter_mut().zip(bill_dates.iter()) {
                    if d > snapshot && b.total_paid_cents == 0 && b.total_due_cents > 0 {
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
                let due_rem_sum: i64 = bills
                    .iter()
                    .zip(bill_dates.iter())
                    .filter(|(_, &(_, d))| d <= snapshot)
                    .map(|(b, _)| b.remaining_due_cents)
                    .sum();
                let mut excess = (due_rem_sum - payoff_quote_cents).max(0);
                let mut open_prin: i64 = bills
                    .iter()
                    .zip(bill_dates.iter())
                    .filter(|(b, &(_, d))| d <= snapshot && b.remaining_due_cents > 0)
                    .map(|(b, _)| open_principal(b))
                    .sum();
                if excess > 0 {
                    for (b, &(_, d)) in bills.iter_mut().zip(bill_dates.iter()).rev() {
                        if excess <= 0 {
                            break;
                        }
                        if d <= snapshot && b.remaining_due_cents > 0 {
                            let cut = excess.min(b.remaining_due_cents);
                            let own = open_principal(b);
                            b.remaining_due_cents -= cut;
                            b.total_due_cents = (b.total_due_cents - cut).max(b.total_paid_cents);
                            // #140 / #145 Small #18: guard strictly on `amort_settled_on.is_some()` so F3-25/F3-88 stay untouched.
                            if amort_settled_on.is_some() {
                                let unpaid = (b.remaining_due_cents - (b.scheduled_fees_cents - b.paid_fees_cents).max(0)).max(0);
                                let prin = (remaining_principal + set_aside_cents - (open_prin - own)).clamp(0, unpaid);
                                open_prin += prin - own;
                                total_scheduled_interest_cents = (total_scheduled_interest_cents - b.scheduled_interest_cents
                                    + b.paid_interest_cents
                                    + (unpaid - prin))
                                    .max(0);
                                b.scheduled_principal_cents = b.paid_principal_cents + prin;
                                b.scheduled_interest_cents = b.paid_interest_cents + (unpaid - prin);
                            }
                            if b.remaining_due_cents == 0 {
                                b.days_past_due = 0;
                                b.status = "PAID".into();
                            }
                            excess -= cut;
                        }
                    }
                } else if due_rem_sum < payoff_quote_cents {
                    let shortfall = payoff_quote_cents - due_rem_sum;
                    if let Some((b, _)) = bills
                        .iter_mut()
                        .zip(bill_dates.iter())
                        .rev()
                        .find(|(b, &(_, d))| d == snapshot && b.remaining_due_cents > 0)
                    {
                        b.total_due_cents =
                            checked_add_i64(b.total_due_cents, shortfall, "maturityShortfallTotal")?;
                        b.remaining_due_cents =
                            checked_add_i64(b.remaining_due_cents, shortfall, "maturityShortfallRem")?;
                    } else if reopened_on_any.is_some() {
                        // #145 Small #18/#19: On reopened loans only, place exact residual shortfall on `d == snapshot`
                        // if present, else wake the first zeroed future bill with residual principal + exact accrued
                        // interest from `snapshot` to its due date.
                        if let Some((b, _)) = bills
                            .iter_mut()
                            .zip(bill_dates.iter())
                            .find(|(b, &(_, d))| d == snapshot && (b.total_paid_cents == 0 || b.remaining_due_cents > 0))
                        {
                            let residual_i = accrued_interest_to_snapshot_cents.min(shortfall);
                            let residual_p = (shortfall - residual_i).max(0);
                            b.scheduled_interest_cents =
                                checked_add_i64(b.scheduled_interest_cents, residual_i, "reopenSnapInt")?;
                            b.scheduled_principal_cents =
                                checked_add_i64(b.scheduled_principal_cents, residual_p, "reopenSnapPrin")?;
                            b.total_due_cents =
                                checked_add_i64(b.total_due_cents, shortfall, "reopenSnapTotal")?;
                            b.remaining_due_cents =
                                checked_add_i64(b.remaining_due_cents, shortfall, "reopenSnapRem")?;
                            b.status = "OPEN".into();
                            total_scheduled_interest_cents =
                                checked_add_i64(total_scheduled_interest_cents, residual_i, "totalScheduledInterestCents")?;
                        } else if let Some(fi) = bills
                            .iter()
                            .zip(bill_dates.iter())
                            .position(|(b, &(_, d))| d > snapshot && b.total_paid_cents == 0 && b.total_due_cents == 0)
                        {
                            let due_y = bill_dates[fi].1;
                            let is_mob = input.billing_model == BillingModel::MonthlyOnBalance;
                            let is_mob_whole = is_mob
                                && !input.partial_months.period_length_is_by_days();
                            let mob_billed_int =
                                (accrued_interest_to_snapshot_cents - mob_closing_stub_interest).max(0);
                            let clears_prin = if is_mob && mob_closing_stub_interest > 0 {
                                cash_to_clear_principal(
                                    &["FEES", "INTEREST", "PRINCIPAL"],
                                    unpaid_fees_now,
                                    mob_billed_int,
                                    checked_add_i64(remaining_principal, set_aside_cents, "reopenWakeClearPrin")?,
                                )
                                .is_some_and(|need| due_rem_sum >= need)
                            } else {
                                true
                            };
                            let eff_shortfall = if is_mob_whole && !clears_prin {
                                (shortfall - mob_closing_stub_interest).max(0)
                            } else {
                                shortfall
                            };
                            let rem_p = eff_shortfall.min(remaining_principal);
                            // Under BY_DAYS when due_rem_sum doesn't trigger near-payoff, stub interest isn't
                            // paid yet and stays non-compounding until `due_y`, so only `eff_shortfall - stub`
                            // earns interest across `[snapshot, due_y]` (#153).
                            let prin_for_extra = if is_mob && !is_mob_whole && !clears_prin {
                                (eff_shortfall - mob_closing_stub_interest).max(0).min(remaining_principal)
                            } else {
                                rem_p
                            };
                            let extra_i = if prin_for_extra > 0 && due_y > snapshot {
                                let period_start_y = Ymd::parse(&bills[fi].period_start);
                                let full_mob_period = is_mob_whole
                                    && reopened_on_any.is_none_or(|rd| period_start_y.is_some_and(|ps| rd <= ps));
                                if full_mob_period {
                                    let pf = period_freqs_cell
                                        .borrow()
                                        .get(fi)
                                        .copied()
                                        .unwrap_or(active_freq_cell.get());
                                    let rate_at_s = rate_overrides_m
                                        .iter()
                                        .rev()
                                        .find(|&&(rd, _)| rd <= snapshot)
                                        .map(|&(_, r)| r)
                                        .unwrap_or(effective_base_rate_m);
                                    let num = (prin_for_extra as i128).saturating_mul(rate_at_s as i128);
                                    let den = (pf.periods_per_year_u32() as i128) * 1_000_000i128;
                                    i128_to_i64_checked(round_rational(num, den, input.rounding_mode), "reopenWakeMobInt")?
                                } else {
                                    let anc = period_anchor_days.get(fi).copied().unwrap_or(effective_first_anchor);
                                    let anc_opt = if use_anchor_for_conv { Some(anc) } else { None };
                                    let pf = period_freqs_cell
                                        .borrow()
                                        .get(fi)
                                        .copied()
                                        .unwrap_or(active_freq_cell.get());
                                    accrue_across_rates_and_anchors(
                                        prin_for_extra,
                                        snapshot,
                                        due_y,
                                        effective_base_rate_m,
                                        &rate_overrides_m,
                                        input.convention,
                                        input.rounding_mode,
                                        anc_opt,
                                        &anchor_schedule,
                                        pf.periods_per_year_u32(),
                                        None,
                                        None,
                                    )?
                                    .0
                                }
                            } else {
                                0
                            };
                            let wake_i = checked_add_i64((eff_shortfall - rem_p).max(0), extra_i, "reopenWakeInt")?;
                            let wake_tot = checked_add_i64(eff_shortfall, extra_i, "reopenWakeTotal")?;
                            let b = &mut bills[fi];
                            b.scheduled_interest_cents = wake_i;
                            b.scheduled_principal_cents = rem_p;
                            b.total_due_cents = wake_tot;
                            b.remaining_due_cents = wake_tot;
                            b.opening_balance_cents = rem_p;
                            b.closing_balance_cents = 0;
                            b.status = if bill_dates[fi].0 <= snapshot { "OPEN".into() } else { "UPCOMING".into() };
                            total_scheduled_interest_cents =
                                checked_add_i64(total_scheduled_interest_cents, wake_i, "totalScheduledInterestCents")?;
                        }
                    }
                }
                // Issue #145 Small #15: when principal was reduced by more than the zeroed later bills held,
                // trim only the surplus scheduled principal above `expected_prin` from due bills without touching
                // `scheduled_interest_cents` or past-maturity payments.
                let base_sched_prin = input
                    .opening
                    .as_ref()
                    .map(|o| {
                        o.scheduled_principal_cents.unwrap_or_else(|| {
                            let past_due_prin: i64 = o
                                .unpaid_bills
                                .iter()
                                .map(|ub| match (ub.remaining_principal_cents, ub.remaining_interest_cents) {
                                    (Some(rp), _) => rp,
                                    (None, Some(ri)) => (ub.remaining_cents - ri).max(0),
                                    (None, None) => ub.remaining_cents,
                                })
                                .fold(0i64, i64::saturating_add);
                            (o.principal_cents - past_due_prin).max(0)
                        })
                    })
                    .unwrap_or(input.principal_cents);
                let mod_sum: i64 = bills
                    .iter()
                    .skip(onboarding_unpaid_count)
                    .map(|b| b.balance_mod_cents)
                    .fold(0i64, i64::saturating_add);
                let expected_prin = base_sched_prin.saturating_add(mod_sum).max(0);
                let sched_prin_sum: i64 = bills
                    .iter()
                    .skip(onboarding_unpaid_count)
                    .map(|b| b.scheduled_principal_cents)
                    .fold(0i64, i64::saturating_add);
                let mut prin_surplus = (sched_prin_sum - expected_prin).max(0);
                if prin_surplus > 0 {
                    for (b, &(_, d)) in bills
                        .iter_mut()
                        .zip(bill_dates.iter())
                        .skip(onboarding_unpaid_count)
                        .rev()
                    {
                        if prin_surplus <= 0 {
                            break;
                        }
                        if d <= snapshot {
                            let p_rem = (b.scheduled_principal_cents - b.paid_principal_cents).max(0);
                            let p_cut = prin_surplus.min(p_rem);
                            if p_cut > 0 {
                                b.scheduled_principal_cents -= p_cut;
                                prin_surplus -= p_cut;
                            }
                        }
                    }
                }
            }
            // 2. Align the projected final open bill (`d == po_d`) to exact `list_final_cents` (up or down!)
            //    and zero any unpaid bills strictly after `po_d`.
            if !capped_on_snapshot {
                if let (Some(po_d), Some(pf_c)) = (proj_po_ymd, list_final_cents) {
                    let shortened = last_nonzero_due.is_some_and(|ld| po_d <= ld);
                    if shortened {
                        for (b, &(_, d)) in bills.iter_mut().zip(bill_dates.iter()) {
                            if d == po_d && d > snapshot {
                                if pf_c != b.remaining_due_cents {
                                    // `pf_c` is all that is left then: fees (this bill's own too), interest and principal.
                                    let old_si = b.scheduled_interest_cents;
                                    let fees = list_final_fees.min(pf_c);
                                    let new_total = checked_add_i64(b.total_paid_cents, pf_c, "listFinalTotal")?;
                                    let paid_fees_in_total =
                                        if input.fees_count_toward_delinquency { b.paid_fees_cents } else { 0 };
                                    let rest = new_total - fees - paid_fees_in_total;
                                    let kept_sp = b.scheduled_principal_cents + principal_moved_by_fees(d, fees);
                                    let int = b.paid_interest_cents + list_final_int.min(pf_c - fees);
                                    let extra_is_int = rest - kept_sp;
                                    let new_si = if new_total > b.total_due_cents && extra_is_int >= old_si.min(int) {
                                        extra_is_int
                                    } else if b.total_paid_cents == 0 {
                                        int
                                    } else {
                                        old_si.min(int)
                                    };
                                    b.scheduled_interest_cents = new_si;
                                    b.scheduled_principal_cents = (rest - new_si).max(0);
                                    b.total_due_cents = new_total;
                                    b.remaining_due_cents = pf_c;
                                    b.closing_balance_cents = 0;
                                    total_scheduled_interest_cents =
                                        (total_scheduled_interest_cents - old_si + b.scheduled_interest_cents).max(0);
                                }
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
        (
            projected_payoff_date,
            projected_final_payment_cents,
            projected_remaining_payments,
        )
    };

    let current_payment_cents = bills
        .iter()
        .zip(bill_dates.iter())
        .find(|(b, &(_, d))| d > snapshot && b.total_due_cents > 0)
        .or_else(|| {
            bills
                .iter()
                .zip(bill_dates.iter())
                .rev()
                .find(|(b, _)| b.total_due_cents > 0)
        })
        .map(|(b, _)| b.total_due_cents)
        .unwrap_or(initial_pmt);

    let has_applied_modify = !modifications_records.is_empty();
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
            || applied_rate_changes > 0
            || has_applied_modify,
        has_payment_overrides: !input.payment_overrides.is_empty()
            || applied_payment_changes > 0
            || has_applied_modify,
        has_balance_modifications: !input.balance_modifications.is_empty()
            || total_capitalized_principal_cents > 0,
        has_term_extension: input.term_extension_months > 0
            || applied_term_changes > 0
            || has_applied_modify,
        has_fees: !input.per_term_fees.is_empty() || !input.fees.is_empty() || input.origination_fee_cents > 0,
        has_refunds: total_refunded_cents > 0,
        payment_frequency: active_freq_cell.get(),
        has_interest_only: input.interest_only_periods > 0 || active_io_periods > 0,
        has_balloon: balloon_cents > 0,
        has_skipped_periods: !skipped_set.borrow().is_empty(),
        has_due_date_overrides: !input.due_date_overrides.is_empty() || applied_due_date_changes > 0,
        has_pre_bill_days: input.pre_bill_days > 0,
        accrual_suspended: accrual_suspended_as_of_snapshot,
        is_canceled: cancel_date_as_of.is_some(),
    };

    let total_paid_cents = checked_add_i64(
        checked_add_i64(total_paid_principal, total_paid_interest, "totalPaidCents")?,
        total_paid_fees,
        "totalPaidCents",
    )?;
    let late_fee_credit_cents: i64 = bills
        .iter()
        .map(|b| b.late_fee_credit_cents)
        .fold(0i64, i64::saturating_add);
    if !is_paid_in_full && late_fee_credit_cents > 0 {
        for (dep_id, d, bill_no, cents) in late_fee_credits.borrow().iter() {
            warnings.push(ServicingWarning {
                code: "LATE_FEE_COUNTED_ON_BILL".into(),
                id: Some(dep_id.clone()),
                date: Some(d.to_iso()),
                message: format!(
                    "{} of payment {} paid a late fee and was also counted toward bill {}. The bill is closed, but the balance still includes that {}.",
                    fmt_usd(*cents), dep_id, bill_no, fmt_usd(*cents)
                ),
            });
        }
    }
    let summary = ServicingSummary {
        late_fee_credit_cents,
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
        current_payment_cents,
        unearned_interest_paid_cents,
        set_aside_cents: if is_paid_in_full { 0 } else { set_aside_cents },
        origination_fee_rebate_cents,
    };

    // Issue #92: Contract-driven late-fee evaluation & optional auto-application
    if let Some(ref rule) = input.late_fee_rule {
        let mut working = input.clone();
        working.late_fee_rule = None;
        let mut auto_added_any = false;
        let mut late_fee_checks: Vec<ServicingLateFeeCheck> = Vec::new();
        let mut matched_fee_indices: HashSet<usize> = HashSet::new();

        // Pre-index caller-supplied LATE fees known as of `as_known_on` and effective <= `snapshot`
        let caller_late_fees: Vec<(usize, Ymd, Option<Ymd>, i64)> = input
            .fees
            .iter()
            .enumerate()
            .filter_map(|(i, f)| {
                if f.kind != DatedFeeKind::Late {
                    return None;
                }
                if !event_known_on(&f.entered_date, as_known_on).unwrap_or(false) {
                    return None;
                }
                let eff = Ymd::parse(&f.effective_date)?;
                if eff > snapshot {
                    return None;
                }
                let bdd = f.bill_due_date.as_deref().filter(|s| !s.trim().is_empty()).and_then(Ymd::parse);
                Some((i, eff, bdd, f.amount_cents))
            })
            .collect();
        let mut match_caller_late_fees =
            |due_ymd: Ymd, next_due_opt: Option<Ymd>, fee_date: Ymd| -> Result<i64, String> {
                let mut total = 0i64;
                for &(fi, feff, bdd_opt, famt) in &caller_late_fees {
                    if matched_fee_indices.contains(&fi) {
                        continue;
                    }
                    let matches = match bdd_opt {
                        Some(bdd) => bdd == due_ymd,
                        None => {
                            feff >= due_ymd
                                && next_due_opt
                                    .is_none_or(|nd| feff < nd || (feff == fee_date && fee_date >= nd))
                        }
                    };
                    if matches {
                        total = checked_add_i64(total, famt, "chargedLateFee")?;
                        matched_fee_indices.insert(fi);
                    }
                }
                Ok(total)
            };

        // Issue #113: O(B) single chronological pass for eligible late-fee evaluations.
        if can_use_single_pass_late_fee(input) {
            let mut cutoff_items: Vec<LateFeeCutoffItem> = Vec::new();
            let mut not_due_checks: Vec<(usize, ServicingLateFeeCheck)> = Vec::new();
            for (bi, (b, &(_, due_ymd))) in bills.iter().zip(bill_dates.iter()).enumerate() {
                if b.total_due_cents <= 0 {
                    continue;
                }
                let mut last_grace = due_ymd.add_days(rule.grace_days as i64);
                if rule.extend_grace_to_business_day {
                    let cal = rule
                        .holiday_calendar
                        .unwrap_or(crate::timing::HolidayCalendar::FederalReserve);
                    let custom_hols: Vec<Ymd> = rule
                        .custom_holidays
                        .iter()
                        .filter_map(|s| Ymd::parse(s))
                        .collect();
                    last_grace = cal.same_or_next_business_day(last_grace, &custom_hols);
                }
                let fee_date = last_grace.add_days(1);
                let next_due_opt = bill_dates.get(bi + 1).map(|&(_, d)| d);
                let charged_fee_cents = match_caller_late_fees(due_ymd, next_due_opt, fee_date)?;
                if fee_date > snapshot {
                    if charged_fee_cents > 0 {
                        not_due_checks.push((
                            bi,
                            ServicingLateFeeCheck {
                                bill_no: b.bill_no,
                                due_date: b.due_date.clone(),
                                last_grace_date: last_grace.to_iso(),
                                fee_date: fee_date.to_iso(),
                                unpaid_due_cents: 0,
                                expected_fee_cents: 0,
                                charged_fee_cents,
                                status: "NOT_DUE".into(),
                            },
                        ));
                    }
                    continue;
                }
                let suspended_on_fee_date = rate_timeline.is_suspended_at(fee_date);
                let is_bill_skipped = skipped_set.borrow().contains(&b.bill_no);
                let eligible = (!is_bill_skipped || rule.assess_on_skipped)
                    && (!suspended_on_fee_date || rule.assess_while_suspended)
                    && rule.max_occurrences_per_period > 0;
                if eligible {
                    cutoff_items.push(LateFeeCutoffItem {
                        bill_idx: bi,
                        bill_no: b.bill_no,
                        due_ymd,
                        last_grace,
                        fee_date,
                        charged_fee_cents,
                        bill_total_due: b.total_due_cents,
                        unpaid_after_grace: 0,
                        expected_fee_cents: 0,
                        needs_exact_probe: false,
                    });
                } else if charged_fee_cents > 0 {
                    not_due_checks.push((
                        bi,
                        ServicingLateFeeCheck {
                            bill_no: b.bill_no,
                            due_date: b.due_date.clone(),
                            last_grace_date: last_grace.to_iso(),
                            fee_date: fee_date.to_iso(),
                            unpaid_due_cents: 0,
                            expected_fee_cents: 0,
                            charged_fee_cents,
                            status: "NOT_DUE".into(),
                        },
                    ));
                }
            }
            cutoff_items.sort_by_key(|it| (it.last_grace, it.bill_idx));

            let mut pass_in = working.clone();
            pass_in.include = Some(vec![ServicingReportSection::Summary]);
            if rule.anti_pyramiding {
                pass_in.fees.retain(|f| f.kind != DatedFeeKind::Late);
                pass_in
                    .per_term_fees
                    .retain(|f| !is_late_per_term_fee(f));
            }
            let mut hook = LateFeeCutoffHook {
                items: cutoff_items,
                next_idx: 0,
                rule,
                rounding_mode: input.rounding_mode,
                auto_added_fees: Vec::new(),
            };
            let _ = evaluate_servicing_loan_inner(&pass_in, true, None, Some(&mut hook))?;
            working.fees.extend(hook.auto_added_fees);

            let mut collected: Vec<(usize, ServicingLateFeeCheck)> = not_due_checks;
            let mut probe_items: Vec<LateFeeCutoffItem> = hook.items;
            probe_items.sort_by_key(|it| it.bill_idx);
            for item in probe_items {
                let (unpaid_after_grace, expected_fee_cents) = if item.needs_exact_probe {
                    let mut probe = working.clone();
                    probe.snapshot_date = item.last_grace.to_iso();
                    probe.include = Some(vec![
                        ServicingReportSection::Bills,
                        ServicingReportSection::Summary,
                    ]);
                    if rule.anti_pyramiding {
                        probe.fees.retain(|f| f.kind != DatedFeeKind::Late);
                        probe
                            .per_term_fees
                            .retain(|f| !is_late_per_term_fee(f));
                    }
                    let probe_rep = evaluate_servicing_loan_with_opts(&probe, true)?;
                    let rem_on_grace = probe_rep
                        .bills
                        .iter()
                        .find(|pb| pb.due_date == item.due_ymd.to_iso())
                        .map(|pb| pb.remaining_due_cents)
                        .unwrap_or(0);
                    let u = if probe_rep.summary.payoff_quote_cents <= 0 {
                        0
                    } else {
                        rem_on_grace.min(probe_rep.summary.payoff_quote_cents)
                    };
                    let exp = calc_late_fee_amount(
                        rule,
                        u,
                        item.bill_total_due,
                        input.rounding_mode,
                    )?;
                    if rule.apply_to_loan && exp > 0 && item.charged_fee_cents == 0 {
                        working.fees.push(ServicingDatedFee {
                            id: format!("AUTO_LATE_{}", item.due_ymd.to_iso()),
                            effective_date: item.fee_date.to_iso(),
                            entered_date: None,
                            kind: DatedFeeKind::Late,
                            amount_cents: exp,
                            waived_date: None,
                            waive_entered_date: None,
                            label: format!("Auto-assessed late fee for bill due {}", item.due_ymd.to_iso()),
                            bill_due_date: Some(item.due_ymd.to_iso()),
                        });
                    }
                    (u, exp)
                } else {
                    (item.unpaid_after_grace, item.expected_fee_cents)
                };
                if rule.apply_to_loan && expected_fee_cents > 0 && item.charged_fee_cents == 0 {
                    auto_added_any = true;
                }
                if expected_fee_cents > 0 || item.charged_fee_cents > 0 {
                    let effective_charged = if rule.apply_to_loan && item.charged_fee_cents == 0 {
                        expected_fee_cents
                    } else {
                        item.charged_fee_cents
                    };
                    let status = if expected_fee_cents == 0 && effective_charged > 0 {
                        "NOT_DUE"
                    } else if effective_charged == expected_fee_cents {
                        "MATCHES"
                    } else if effective_charged > expected_fee_cents {
                        "TOO_HIGH"
                    } else {
                        "MISSING"
                    };
                    collected.push((
                        item.bill_idx,
                        ServicingLateFeeCheck {
                            bill_no: item.bill_no,
                            due_date: item.due_ymd.to_iso(),
                            last_grace_date: item.last_grace.to_iso(),
                            fee_date: item.fee_date.to_iso(),
                            unpaid_due_cents: unpaid_after_grace,
                            expected_fee_cents,
                            charged_fee_cents: effective_charged,
                            status: status.into(),
                        },
                    ));
                }
            }
            collected.sort_by_key(|(bi, _)| *bi);
            late_fee_checks = collected.into_iter().map(|(_, c)| c).collect();
        } else {
        let handoff = input.opening.as_ref().and_then(|o| Ymd::parse(&o.as_of));
        for (bi, (b, &(_, due_ymd))) in bills.iter().zip(bill_dates.iter()).enumerate() {
            if b.total_due_cents <= 0 {
                continue;
            }
            let mut last_grace = due_ymd.add_days(rule.grace_days as i64);
            if rule.extend_grace_to_business_day {
                let cal = rule
                    .holiday_calendar
                    .unwrap_or(crate::timing::HolidayCalendar::FederalReserve);
                let custom_hols: Vec<Ymd> = rule
                    .custom_holidays
                    .iter()
                    .filter_map(|s| Ymd::parse(s))
                    .collect();
                last_grace = cal.same_or_next_business_day(last_grace, &custom_hols);
            }
            let mut fee_date = last_grace.add_days(1);
            let next_due_opt = bill_dates.get(bi + 1).map(|&(_, d)| d);

            if fee_date > snapshot {
                let charged_fee_cents = match_caller_late_fees(due_ymd, next_due_opt, fee_date)?;
                if charged_fee_cents > 0 {
                    late_fee_checks.push(ServicingLateFeeCheck {
                        bill_no: b.bill_no,
                        due_date: b.due_date.clone(),
                        last_grace_date: last_grace.to_iso(),
                        fee_date: fee_date.to_iso(),
                        unpaid_due_cents: 0,
                        expected_fee_cents: 0,
                        charged_fee_cents,
                        status: "NOT_DUE".into(),
                    });
                }
                continue;
            }

            let suspended_on_fee_date = rate_timeline.is_suspended_at(fee_date);
            let is_bill_skipped = skipped_set.borrow().contains(&b.bill_no);
            // A fee day on or before handoff was judged prior to takeover and belongs in `opening` (#124).
            let eligible = handoff.is_none_or(|h| fee_date > h)
                && (!is_bill_skipped || rule.assess_on_skipped)
                && (!suspended_on_fee_date || rule.assess_while_suspended)
                && rule.max_occurrences_per_period > 0;

            let unpaid_after_grace = if eligible {
                let mut probe = working.clone();
                probe.snapshot_date = last_grace.to_iso();
                probe.include = Some(vec![
                    ServicingReportSection::Bills,
                    ServicingReportSection::Summary,
                ]);
                if rule.anti_pyramiding {
                    // Anti-pyramiding (#92): ignore prior LATE fees when deciding whether a bill is late!
                    probe.fees.retain(|f| f.kind != DatedFeeKind::Late);
                    probe.per_term_fees.retain(|f| !is_late_per_term_fee(f));
                }
                let unpaid_on_grace = |p: &ServicingLoanInput| -> Result<i64, String> {
                    let rep = evaluate_servicing_loan_with_opts(p, true)?;
                    let rem = rep
                        .bills
                        .iter()
                        .find(|pb| pb.due_date == b.due_date)
                        .map_or(0, |pb| pb.remaining_due_cents);
                    Ok(rem.min(rep.summary.payoff_quote_cents.max(0)))
                };
                let mut unpaid = unpaid_on_grace(&probe)?;
                if unpaid == 0 {
                    // A payment returned after grace days leaves the bill late from the return date (#124).
                    let mut backs: Vec<(Ymd, usize)> = Vec::new();
                    for (i, d) in probe.deposits.iter().enumerate() {
                        let back = d.returned_date.as_deref().and_then(Ymd::parse);
                        let known = event_known_on(&d.entered_date, as_known_on)?
                            && event_known_on(&d.return_entered_date, as_known_on)?;
                        if let (true, true, Some(rd)) = (d.active, known, back) {
                            if rd > last_grace
                                && rd <= snapshot
                                && Ymd::parse(&d.effective_date).is_some_and(|e| e <= last_grace)
                            {
                                backs.push((rd, i));
                            }
                        }
                    }
                    backs.sort();
                    let mut k = 0usize;
                    while k < backs.len() {
                        let rd = backs[k].0;
                        while k < backs.len() && backs[k].0 == rd {
                            probe.deposits[backs[k].1].active = false;
                            k += 1;
                        }
                        unpaid = unpaid_on_grace(&probe)?;
                        if unpaid > 0 {
                            fee_date = rd.max(fee_date);
                            if !rule.assess_while_suspended && rate_timeline.is_suspended_at(fee_date) {
                                unpaid = 0;
                            }
                            break;
                        }
                    }
                }
                unpaid
            } else {
                0
            };

            let expected_fee_cents =
                calc_late_fee_amount(rule, unpaid_after_grace, b.total_due_cents, input.rounding_mode)?;
            let charged_fee_cents = match_caller_late_fees(due_ymd, next_due_opt, fee_date)?;

            if rule.apply_to_loan && expected_fee_cents > 0 && charged_fee_cents == 0 {
                working.fees.push(ServicingDatedFee {
                    id: format!("AUTO_LATE_{}", b.due_date),
                    effective_date: fee_date.to_iso(),
                    entered_date: None,
                    kind: DatedFeeKind::Late,
                    amount_cents: expected_fee_cents,
                    waived_date: None,
                    waive_entered_date: None,
                    label: format!("Auto-assessed late fee for bill due {}", b.due_date),
                    bill_due_date: Some(b.due_date.clone()),
                });
                auto_added_any = true;
            }

            if expected_fee_cents > 0 || charged_fee_cents > 0 {
                let effective_charged = if rule.apply_to_loan && charged_fee_cents == 0 {
                    expected_fee_cents
                } else {
                    charged_fee_cents
                };
                let status = if expected_fee_cents == 0 && effective_charged > 0 {
                    "NOT_DUE"
                } else if effective_charged == expected_fee_cents {
                    "MATCHES"
                } else if effective_charged > expected_fee_cents {
                    "TOO_HIGH"
                } else {
                    "MISSING"
                };
                late_fee_checks.push(ServicingLateFeeCheck {
                    bill_no: b.bill_no,
                    due_date: b.due_date.clone(),
                    last_grace_date: last_grace.to_iso(),
                    fee_date: fee_date.to_iso(),
                    unpaid_due_cents: unpaid_after_grace,
                    expected_fee_cents,
                    charged_fee_cents: effective_charged,
                    status: status.into(),
                });
            }
        }
        }

        if auto_added_any {
            let mut applied_rep = evaluate_servicing_loan_with_opts(&working, skip_projection)?;
            if wants_section(ServicingReportSection::LateFees) {
                applied_rep.late_fees = late_fee_checks;
            }
            return Ok(applied_rep);
        }

        if input.billing_model == BillingModel::Amortized {
            put_closing_payments_on_bills(&mut bills, &mut deposit_traces, &amort_closing_deposits);
        } else {
            split_bill_lines_like_payments(&mut bills, &mut deposit_traces);
        }
        sync_bill_payment_slices_to_totals(&mut bills, &mut deposit_traces);

        let markdown_explanation = if wants_section(ServicingReportSection::Markdown) {
            format!(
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
            )
        } else {
            String::new()
        };

        return Ok(ServicingEvaluationReport {
            core_version: env!("CARGO_PKG_VERSION").to_string(),
            loan_id: input.id.clone(),
            loan_name: input.name.clone(),
            snapshot_date: input.snapshot_date.clone(),
            highlights,
            summary,
            tila: if wants_section(ServicingReportSection::Tila) { tila } else { TilaDisclosure::default() },
            bills: if wants_section(ServicingReportSection::Bills) { bills } else { Vec::new() },
            deposit_traces: if wants_section(ServicingReportSection::DepositTraces) { deposit_traces } else { Vec::new() },
            fee_ledger: if wants_section(ServicingReportSection::FeeLedger) { fee_ledger } else { Vec::new() },
            interest_adjustments: if wants_section(ServicingReportSection::InterestAdjustments) { interest_adjustment_records } else { Vec::new() },
            accrual_lines: if wants_section(ServicingReportSection::AccrualLines) { accrual_lines } else { Vec::new() },
            closing_snapshot: if wants_section(ServicingReportSection::ClosingSnapshot) { closing_snapshot } else { ServicingOpeningState::default() },
            markdown_explanation,
            warnings: if wants_section(ServicingReportSection::Warnings) { warnings } else { Vec::new() },
            late_fees: if wants_section(ServicingReportSection::LateFees) { late_fee_checks } else { Vec::new() },
            modifications: if wants_section(ServicingReportSection::Modifications) { modifications_records } else { Vec::new() },
            amounts_asked: Vec::new(),
            included_sections: input.include.clone(),
        });
    }

    if input.billing_model == BillingModel::Amortized {
        put_closing_payments_on_bills(&mut bills, &mut deposit_traces, &amort_closing_deposits);
    } else {
        split_bill_lines_like_payments(&mut bills, &mut deposit_traces);
    }
    sync_bill_payment_slices_to_totals(&mut bills, &mut deposit_traces);

    let markdown_explanation = if wants_section(ServicingReportSection::Markdown) {
        format!(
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
        )
    } else {
        String::new()
    };

    Ok(ServicingEvaluationReport {
        core_version: env!("CARGO_PKG_VERSION").to_string(),
        loan_id: input.id.clone(),
        loan_name: input.name.clone(),
        snapshot_date: input.snapshot_date.clone(),
        highlights,
        summary,
        tila: if wants_section(ServicingReportSection::Tila) { tila } else { TilaDisclosure::default() },
        bills: if wants_section(ServicingReportSection::Bills) { bills } else { Vec::new() },
        deposit_traces: if wants_section(ServicingReportSection::DepositTraces) { deposit_traces } else { Vec::new() },
        fee_ledger: if wants_section(ServicingReportSection::FeeLedger) { fee_ledger } else { Vec::new() },
        interest_adjustments: if wants_section(ServicingReportSection::InterestAdjustments) { interest_adjustment_records } else { Vec::new() },
        accrual_lines: if wants_section(ServicingReportSection::AccrualLines) { accrual_lines } else { Vec::new() },
        closing_snapshot: if wants_section(ServicingReportSection::ClosingSnapshot) { closing_snapshot } else { ServicingOpeningState::default() },
        markdown_explanation,
        warnings: if wants_section(ServicingReportSection::Warnings) { warnings } else { Vec::new() },
        late_fees: Vec::new(),
        modifications: if wants_section(ServicingReportSection::Modifications) { modifications_records } else { Vec::new() },
        amounts_asked: Vec::new(),
        included_sections: input.include.clone(),
    })
}

/// Unified post-payoff reopening rule across DSI, MONTHLY_ON_BALANCE, and AMORTIZED
/// (#147 Example A, #145 Small #16/#17/#18/#19):
/// 1. Consolidates any payment slices spilled onto bills strictly after the settlement bill back onto `own_idx`.
/// 2. Collapses interim bills with `bi > own_idx && due <= reopen_d` to `$0.00` (`PAID`).
/// 3. Rebuilds open bills strictly after `reopen_d` from `reopen_prin`/`reopen_int` (`openingBalanceCents = 0`
///    and `balanceModCents = reopen_prin` for `balanceModifications`, or `openingBalanceCents = reopen_prin`
///    for `#147` cash refunds), ensuring the reopened balance is billed on the very next scheduled bill.
#[allow(clippy::too_many_arguments)]
fn rebuild_reopened_bills_after_payoff(
    settled_on: Ymd,
    reopen_d: Ymd,
    reopen_prin: i64,
    reopen_int: i64,
    from_bal_mod: bool,
    paid_ahead_reopen: bool,
    active_reg_pmt: i64,
    billing_model: BillingModel,
    convention: DayCountConvention,
    rounding_mode: RoundingMode,
    use_anchor_for_conv: bool,
    effective_first_anchor: u8,
    base_rate_m: i64,
    rate_overrides_m: &[(Ymd, i64)],
    anchor_schedule: &[(Ymd, u8)],
    period_anchor_days: &[u8],
    period_freqs: &[PaymentFrequency],
    active_freq: PaymentFrequency,
    active_sm_pair: [u8; 2],
    mob_period_by_days: bool,
    bills: &mut [ServicingBill],
    bill_dates: &[(Ymd, Ymd)],
    traces: &mut [DepositAllocationTrace],
    bill_reopen_due_floor: &mut Vec<Option<Ymd>>,
) -> Result<(), String> {
    if bills.is_empty() || bill_dates.is_empty() || (reopen_prin <= 0 && reopen_int <= 0) {
        return Ok(());
    }
    if bill_reopen_due_floor.len() < bills.len() {
        bill_reopen_due_floor.resize(bills.len(), None);
    }
    // Own period bill for the payoff deposit.
    let own_idx = bill_dates
        .iter()
        .position(|&(_, d)| d >= settled_on)
        .unwrap_or(bills.len().saturating_sub(1));
    let own_bill_no = bills[own_idx].bill_no;
    let own_due_iso = bills[own_idx].due_date.clone();
    // Under paid-ahead (`!convertExcessToPrincipal`), money the lender keeps continues covering subsequent bills (#153).
    let per_bill = active_reg_pmt.max(1);
    let kept: i64 = if !paid_ahead_reopen || from_bal_mod {
        0
    } else {
        bills[own_idx..].iter().map(|b| b.total_paid_cents).sum()
    };
    let first_open = own_idx + (kept / per_bill) as usize;
    let part_paid = kept % per_bill;

    // 1. Consolidate payment slices spilled onto bills strictly after `own_idx` back onto `own_idx`.
    let mut moved_fees = 0i64;
    let mut moved_int = 0i64;
    let mut moved_prin = 0i64;
    let mut moved_lfc = 0i64;
    let mut moved_slices: Vec<BillPaymentSlice> = Vec::new();
    let mut moved_bill_nos: Vec<u32> = Vec::new();
    for b in bills.iter_mut().skip(own_idx + 1) {
        if b.total_paid_cents > 0 || !b.payments.is_empty() || b.late_fee_credit_cents > 0 {
            moved_bill_nos.push(b.bill_no);
            moved_fees += b.paid_fees_cents;
            moved_int += b.paid_interest_cents;
            moved_prin += b.paid_principal_cents;
            moved_lfc += b.late_fee_credit_cents;
            moved_slices.append(&mut b.payments);
            b.paid_fees_cents = 0;
            b.paid_interest_cents = 0;
            b.paid_principal_cents = 0;
            b.late_fee_credit_cents = 0;
            b.total_paid_cents = 0;
            b.split_payment = false;
        }
    }
    if !moved_bill_nos.is_empty() {
        let own = &mut bills[own_idx];
        own.paid_fees_cents = checked_add_i64(own.paid_fees_cents, moved_fees, "reopenOwnPaidFees")?;
        own.paid_interest_cents = checked_add_i64(own.paid_interest_cents, moved_int, "reopenOwnPaidInt")?;
        own.paid_principal_cents = checked_add_i64(own.paid_principal_cents, moved_prin, "reopenOwnPaidPrin")?;
        own.late_fee_credit_cents = checked_add_i64(own.late_fee_credit_cents, moved_lfc, "reopenOwnLateFeeCredit")?;
        own.total_paid_cents = checked_add_i64(
            checked_add_i64(own.paid_fees_cents, own.paid_interest_cents, "reopenOwnTotalPaid")?,
            own.paid_principal_cents,
            "reopenOwnTotalPaid",
        )?;
        for sl in moved_slices {
            if let Some(ex) = own.payments.iter_mut().find(|p| p.deposit_id == sl.deposit_id) {
                ex.allocated_fees_cents += sl.allocated_fees_cents;
                ex.allocated_interest_cents += sl.allocated_interest_cents;
                ex.allocated_principal_cents += sl.allocated_principal_cents;
                ex.total_cents += sl.total_cents;
            } else {
                own.payments.push(sl);
            }
        }
        own.split_payment = own.payments.len() > 1;
        for t in traces.iter_mut() {
            let mut add_f = 0i64;
            let mut add_i = 0i64;
            let mut add_p = 0i64;
            t.bill_allocations.retain(|a| {
                if moved_bill_nos.contains(&a.bill_no) {
                    add_f += a.allocated_fees_cents;
                    add_i += a.allocated_interest_cents;
                    add_p += a.allocated_principal_cents;
                    false
                } else {
                    true
                }
            });
            if add_f + add_i + add_p > 0 {
                t.bills_touched.retain(|no| !moved_bill_nos.contains(no));
                if !t.bills_touched.contains(&own_bill_no) {
                    t.bills_touched.push(own_bill_no);
                }
                if let Some(ex) = t.bill_allocations.iter_mut().find(|a| a.bill_no == own_bill_no) {
                    ex.allocated_fees_cents += add_f;
                    ex.allocated_interest_cents += add_i;
                    ex.allocated_principal_cents += add_p;
                    ex.total_cents += add_f + add_i + add_p;
                    ex.bill_remaining_after_cents = 0;
                } else {
                    t.bill_allocations.push(DepositBillAllocation {
                        bill_no: own_bill_no,
                        due_date: own_due_iso.clone(),
                        allocated_fees_cents: add_f,
                        allocated_interest_cents: add_i,
                        allocated_principal_cents: add_p,
                        total_cents: add_f + add_i + add_p,
                        bill_remaining_after_cents: 0,
                    });
                }
            }
        }
    }
    // Settle `own_idx` cleanly at its paid totals.
    {
        let own = &mut bills[own_idx];
        own.scheduled_fees_cents = own.paid_fees_cents;
        own.scheduled_interest_cents = own.paid_interest_cents;
        own.scheduled_principal_cents = own.paid_principal_cents;
        own.total_due_cents = own.total_paid_cents;
        own.remaining_due_cents = 0;
        own.closing_balance_cents = 0;
        own.days_past_due = 0;
        own.status = "PAID".into();
    }
    // Settle any earlier bill whose cash was partially reversed by a post-payoff refund (#153 Part D).
    for b in bills[..own_idx]
        .iter_mut()
        .filter(|b| b.remaining_due_cents == 0 && b.total_paid_cents < b.total_due_cents)
    {
        b.scheduled_fees_cents = b.paid_fees_cents;
        b.scheduled_interest_cents = b.paid_interest_cents;
        b.scheduled_principal_cents = b.paid_principal_cents;
        b.total_due_cents = b.total_paid_cents;
    }

    // 2. Collapse interim bills strictly after `own_idx` and due `<= reopen_d`.
    for bi in (own_idx + 1)..bills.len() {
        if bill_dates[bi].1 <= reopen_d {
            let b = &mut bills[bi];
            b.opening_balance_cents = 0;
            b.balance_mod_cents = 0;
            b.scheduled_fees_cents = 0;
            b.scheduled_interest_cents = 0;
            b.scheduled_principal_cents = 0;
            b.total_due_cents = 0;
            b.remaining_due_cents = 0;
            b.closing_balance_cents = 0;
            b.days_past_due = 0;
            b.status = "PAID".into();
        }
    }

    // 3. Rebuild open bills strictly after `reopen_d`.
    if let Some(fri) = bill_dates.iter().position(|&(_, d)| d > reopen_d) {
        let mut prev_d = reopen_d;
        let mut bal = reopen_prin;
        let mut rem_int = reopen_int;
        let last_idx = bills.len() - 1;
        for bi in fri..bills.len() {
            let due_d = bill_dates[bi].1;
            let pf = period_freqs.get(bi).copied().unwrap_or(active_freq);
            let ppy = pf.periods_per_year_u32();
            let anc = period_anchor_days.get(bi).copied().unwrap_or(effective_first_anchor);
            let anc_opt = if use_anchor_for_conv { Some(anc) } else { None };
            let b = &mut bills[bi];
            let keep_own_paid = bi == own_idx && b.total_paid_cents > 0;
            if !keep_own_paid {
                if bi == fri && from_bal_mod {
                    b.opening_balance_cents = 0;
                    b.balance_mod_cents = reopen_prin;
                } else {
                    b.opening_balance_cents = bal;
                    b.balance_mod_cents = 0;
                }
            } else if from_bal_mod {
                b.balance_mod_cents = reopen_prin;
            }
            if bal == 0 && rem_int == 0 {
                if !keep_own_paid {
                    b.scheduled_fees_cents = 0;
                    b.scheduled_interest_cents = 0;
                    b.scheduled_principal_cents = 0;
                    b.total_due_cents = 0;
                    b.remaining_due_cents = 0;
                    b.closing_balance_cents = 0;
                    b.days_past_due = 0;
                    b.status = "PAID".into();
                }
                continue;
            }
            let p_int = if bal > 0 && due_d > prev_d {
                let is_whole = pf.is_whole_period(prev_d, due_d, anc, active_sm_pair);
                // A balance that returns inside a period earns day-count interest from the refund date, not a full month (#153 Part C).
                let from_period_start = Ymd::parse(&b.period_start).is_some_and(|ps| prev_d == ps);
                if billing_model == BillingModel::MonthlyOnBalance
                    && (is_whole || (!mob_period_by_days && from_period_start))
                {
                    let rate_at_start = rate_overrides_m
                        .iter()
                        .rev()
                        .find(|&&(rd, _)| rd <= prev_d)
                        .map(|&(_, r)| r)
                        .unwrap_or(base_rate_m);
                    let num = (bal as i128).saturating_mul(rate_at_start as i128);
                    let den = (ppy as i128) * 1_000_000i128;
                    i128_to_i64_checked(round_rational(num, den, rounding_mode), "reopenMobInt")?
                } else {
                    accrue_across_rates_and_anchors(
                        bal,
                        prev_d,
                        due_d,
                        base_rate_m,
                        rate_overrides_m,
                        convention,
                        rounding_mode,
                        anc_opt,
                        anchor_schedule,
                        ppy,
                        None,
                        None,
                    )?
                    .0
                }
            } else {
                0
            };
            let tot_i = checked_add_i64(p_int, rem_int, "reopenTotInt")?;
            if bi < first_open && bi != last_idx {
                rem_int = tot_i;
                if !keep_own_paid {
                    b.scheduled_fees_cents = 0;
                    b.scheduled_interest_cents = 0;
                    b.scheduled_principal_cents = 0;
                    b.total_due_cents = 0;
                    b.remaining_due_cents = 0;
                    b.days_past_due = 0;
                    b.status = "PAID".into();
                }
                b.closing_balance_cents = bal;
                prev_d = due_d;
                continue;
            }
            let (int_c, prin_c) = if bi == last_idx {
                (tot_i, bal)
            } else {
                let asked = if paid_ahead_reopen && bi == first_open {
                    (per_bill - part_paid).max(1)
                } else {
                    per_bill
                };
                let target = asked.min(checked_add_i64(bal, tot_i, "reopenNeed")?);
                let ic = tot_i.min(target);
                let pc = (target - ic).min(bal);
                (ic, pc)
            };
            rem_int = (tot_i - int_c).max(0);
            let td = checked_add_i64(int_c, prin_c, "reopenTotalDue")?;
            if keep_own_paid {
                b.scheduled_interest_cents = checked_add_i64(b.scheduled_interest_cents, int_c, "reopenOwnInt")?;
                b.scheduled_principal_cents = checked_add_i64(b.scheduled_principal_cents, prin_c, "reopenOwnPrin")?;
                b.total_due_cents = checked_add_i64(b.total_due_cents, td, "reopenOwnTotal")?;
                b.remaining_due_cents = td;
                b.closing_balance_cents = (bal - prin_c).max(0);
            } else {
                b.scheduled_fees_cents = 0;
                b.scheduled_interest_cents = int_c;
                b.scheduled_principal_cents = prin_c;
                b.total_due_cents = td;
                b.remaining_due_cents = td;
                b.closing_balance_cents = (bal - prin_c).max(0);
            }
            b.days_past_due = 0;
            b.status = "UPCOMING".into();
            bal = (bal - prin_c).max(0);
            prev_d = due_d;
        }
    } else if !bills.is_empty() {
        let last_i = bills.len() - 1;
        let last_b = &mut bills[last_i];
        let add_tot = checked_add_i64(reopen_prin, reopen_int, "reopenPostMatTotal")?;
        if from_bal_mod {
            last_b.balance_mod_cents = checked_add_i64(last_b.balance_mod_cents, reopen_prin, "reopenPostMatMod")?;
        }
        last_b.scheduled_interest_cents = checked_add_i64(last_b.scheduled_interest_cents, reopen_int, "reopenPostMatInt")?;
        last_b.scheduled_principal_cents = checked_add_i64(last_b.scheduled_principal_cents, reopen_prin, "reopenPostMatPrin")?;
        last_b.total_due_cents = checked_add_i64(last_b.total_due_cents, add_tot, "reopenPostMatDue")?;
        last_b.remaining_due_cents = checked_add_i64(last_b.remaining_due_cents, add_tot, "reopenPostMatRem")?;
        bill_reopen_due_floor[last_i] = Some(
            bill_reopen_due_floor[last_i].map_or(reopen_d, |e| e.max(reopen_d)),
        );
    }
    Ok(())
}

/// Apply a forward-dated cash refund (`mode == CASH_REFUND` or `isAdhocRefund == true`, #147):
/// 1. Deduct from unallocated overpayment first.
/// 2. Reverse remaining cash from the end of the payment (PRINCIPAL -> INTEREST -> FEES) without
///    back-dating interest before `ref_date`.
/// 3. For reopened bills due before `ref_date` (when the loan was not previously paid off), floor their
///    delinquency date to `ref_date` so the borrower is 0 days late on `ref_date`.
///
/// Returns `(rev_principal_cents, rev_interest_cents, rev_fees_cents)` to add back to live balances.
#[allow(clippy::too_many_arguments)]
fn apply_cash_refund_event(
    ref_date: Ymd,
    refund: &ServicingRefund,
    linked_dep_id: Option<&str>,
    adhoc_dep: Option<&ServicingDeposit>,
    was_paid_off: bool,
    prin_before: i64,
    total_refunded_cents: &mut i64,
    total_overpayment_cents: &mut i64,
    traces: &mut Vec<DepositAllocationTrace>,
    bills: &mut [ServicingBill],
    bill_dates: &[(Ymd, Ymd)],
    bill_reopen_due_floor: &mut Vec<Option<Ymd>>,
    dated_fees: &mut [DatedFeeState],
) -> Result<(i64, i64, i64), String> {
    if bill_reopen_due_floor.len() < bills.len() {
        bill_reopen_due_floor.resize(bills.len(), None);
    }
    let amt = refund.amount_cents.max(0);
    if amt == 0 {
        return Ok((0, 0, 0));
    }
    *total_refunded_cents = checked_add_i64(*total_refunded_cents, amt, "totalRefundedCents")?;
    let mut rem = amt;
    let mut rev_prin = 0i64;
    let mut rev_int = 0i64;
    let mut rev_fees = 0i64;

    let target_indices: Vec<usize> = if let Some(lid) = linked_dep_id {
        traces
            .iter()
            .enumerate()
            .filter(|(_, t)| t.deposit_id == lid && t.applied_as_of_snapshot)
            .map(|(i, _)| i)
            .collect()
    } else {
        (0..traces.len())
            .rev()
            .filter(|&i| traces[i].active && traces[i].applied_as_of_snapshot)
            .collect()
    };

    // 0. Held unallocated overpayment goes back first: target payment's own, then any other applied payment (#153 Part A).
    let own_first: Vec<usize> = target_indices
        .iter()
        .copied()
        .chain((0..traces.len()).rev().filter(|i| !target_indices.contains(i)))
        .collect();
    for ti in own_first {
        let t = &mut traces[ti];
        if rem <= 0 || !t.active || !t.applied_as_of_snapshot {
            continue;
        }
        let held = rem
            .min(t.unallocated_excess_cents.max(0))
            .min((*total_overpayment_cents).max(0));
        if held > 0 {
            t.unallocated_excess_cents -= held;
            t.refunded_cents = checked_add_i64(t.refunded_cents, held, "traceRefunded")?;
            if !t.refunds.iter().any(|r| r.id == refund.id && r.effective_date == refund.effective_date) {
                t.refunds.push(refund.clone());
            }
            *total_overpayment_cents -= held;
            rem -= held;
        }
    }

    for ti in target_indices {
        if rem <= 0 {
            break;
        }
        let mut taken_from_trace = 0i64;
        // 1. Overpayment first.
        let from_ov = rem
            .min(traces[ti].unallocated_excess_cents.max(0))
            .min((*total_overpayment_cents).max(0));
        if from_ov > 0 {
            traces[ti].unallocated_excess_cents -= from_ov;
            *total_overpayment_cents -= from_ov;
            rem -= from_ov;
            taken_from_trace += from_ov;
        }
        // 2. Principal from end of payment (excess_to_principal first, then bill allocations backwards).
        let take_p = rem.min(traces[ti].allocated_principal_cents.max(0));
        if take_p > 0 {
            let mut p_left = take_p;
            let ex_p = p_left.min(traces[ti].excess_to_principal_cents.max(0));
            traces[ti].excess_to_principal_cents -= ex_p;
            p_left -= ex_p;
            let dep_id = traces[ti].deposit_id.clone();
            for a in traces[ti].bill_allocations.iter_mut().rev() {
                if p_left <= 0 {
                    break;
                }
                let cut = p_left.min(a.allocated_principal_cents.max(0));
                if cut > 0 {
                    a.allocated_principal_cents -= cut;
                    a.total_cents = (a.total_cents - cut).max(0);
                    p_left -= cut;
                    if let Some((bi, b)) = bills.iter_mut().enumerate().find(|(_, b)| b.bill_no == a.bill_no) {
                        b.paid_principal_cents = (b.paid_principal_cents - cut).max(0);
                        b.total_paid_cents = (b.total_paid_cents - cut).max(0);
                        if !was_paid_off {
                            b.remaining_due_cents = (b.remaining_due_cents + cut).min(b.total_due_cents);
                            if bill_dates.get(bi).is_some_and(|&(_, d)| d < ref_date) {
                                bill_reopen_due_floor[bi] = Some(
                                    bill_reopen_due_floor[bi].map_or(ref_date, |e| e.max(ref_date)),
                                );
                            }
                        }
                        let mut s_rem = cut;
                        for s in b.payments.iter_mut().rev().filter(|s| s.deposit_id == dep_id) {
                            if s_rem <= 0 {
                                break;
                            }
                            let sc = s_rem.min(s.allocated_principal_cents.max(0));
                            if sc > 0 {
                                s.allocated_principal_cents -= sc;
                                s.total_cents = (s.total_cents - sc).max(0);
                                s_rem -= sc;
                            }
                        }
                        b.payments.retain(|s| s.total_cents > 0);
                        b.split_payment = b.payments.len() > 1;
                        a.bill_remaining_after_cents = b.remaining_due_cents;
                    }
                }
            }
            traces[ti].allocated_principal_cents -= take_p;
            traces[ti].net_applied_cents = (traces[ti].net_applied_cents - take_p).max(0);
            rem -= take_p;
            rev_prin = checked_add_i64(rev_prin, take_p, "refundRevPrin")?;
            taken_from_trace += take_p;
        }
        // 3. Interest from end of payment.
        let take_i = rem.min(traces[ti].allocated_interest_cents.max(0));
        if take_i > 0 {
            let mut i_left = take_i;
            let dep_id = traces[ti].deposit_id.clone();
            for a in traces[ti].bill_allocations.iter_mut().rev() {
                if i_left <= 0 {
                    break;
                }
                let cut = i_left.min(a.allocated_interest_cents.max(0));
                if cut > 0 {
                    a.allocated_interest_cents -= cut;
                    a.total_cents = (a.total_cents - cut).max(0);
                    i_left -= cut;
                    if let Some((bi, b)) = bills.iter_mut().enumerate().find(|(_, b)| b.bill_no == a.bill_no) {
                        b.paid_interest_cents = (b.paid_interest_cents - cut).max(0);
                        b.total_paid_cents = (b.total_paid_cents - cut).max(0);
                        if !was_paid_off {
                            b.remaining_due_cents = (b.remaining_due_cents + cut).min(b.total_due_cents);
                            if bill_dates.get(bi).is_some_and(|&(_, d)| d < ref_date) {
                                bill_reopen_due_floor[bi] = Some(
                                    bill_reopen_due_floor[bi].map_or(ref_date, |e| e.max(ref_date)),
                                );
                            }
                        }
                        let mut s_rem = cut;
                        for s in b.payments.iter_mut().rev().filter(|s| s.deposit_id == dep_id) {
                            if s_rem <= 0 {
                                break;
                            }
                            let sc = s_rem.min(s.allocated_interest_cents.max(0));
                            if sc > 0 {
                                s.allocated_interest_cents -= sc;
                                s.total_cents = (s.total_cents - sc).max(0);
                                s_rem -= sc;
                            }
                        }
                        b.payments.retain(|s| s.total_cents > 0);
                        b.split_payment = b.payments.len() > 1;
                        a.bill_remaining_after_cents = b.remaining_due_cents;
                    }
                }
            }
            traces[ti].allocated_interest_cents -= take_i;
            traces[ti].net_applied_cents = (traces[ti].net_applied_cents - take_i).max(0);
            rem -= take_i;
            rev_int = checked_add_i64(rev_int, take_i, "refundRevInt")?;
            taken_from_trace += take_i;
        }
        // 4. Fees from end of payment.
        let take_f = rem.min(traces[ti].allocated_fees_cents.max(0));
        if take_f > 0 {
            let mut f_left = take_f;
            let dep_id = traces[ti].deposit_id.clone();
            for df in dated_fees.iter_mut().rev() {
                if f_left <= 0 {
                    break;
                }
                if df.paid_by.contains(&dep_id) && df.paid_cents > 0 {
                    let cut = f_left.min(df.paid_cents);
                    df.paid_cents -= cut;
                    f_left -= cut;
                }
            }
            for a in traces[ti].bill_allocations.iter_mut().rev() {
                if f_left <= 0 {
                    break;
                }
                let cut = f_left.min(a.allocated_fees_cents.max(0));
                if cut > 0 {
                    a.allocated_fees_cents -= cut;
                    a.total_cents = (a.total_cents - cut).max(0);
                    f_left -= cut;
                    if let Some((bi, b)) = bills.iter_mut().enumerate().find(|(_, b)| b.bill_no == a.bill_no) {
                        b.paid_fees_cents = (b.paid_fees_cents - cut).max(0);
                        b.total_paid_cents = (b.total_paid_cents - cut).max(0);
                        if !was_paid_off {
                            b.remaining_due_cents = (b.remaining_due_cents + cut).min(b.total_due_cents);
                            if bill_dates.get(bi).is_some_and(|&(_, d)| d < ref_date) {
                                bill_reopen_due_floor[bi] = Some(
                                    bill_reopen_due_floor[bi].map_or(ref_date, |e| e.max(ref_date)),
                                );
                            }
                        }
                        let mut s_rem = cut;
                        for s in b.payments.iter_mut().rev().filter(|s| s.deposit_id == dep_id) {
                            if s_rem <= 0 {
                                break;
                            }
                            let sc = s_rem.min(s.allocated_fees_cents.max(0));
                            if sc > 0 {
                                s.allocated_fees_cents -= sc;
                                s.total_cents = (s.total_cents - sc).max(0);
                                s_rem -= sc;
                            }
                        }
                        b.payments.retain(|s| s.total_cents > 0);
                        b.split_payment = b.payments.len() > 1;
                        a.bill_remaining_after_cents = b.remaining_due_cents;
                    }
                }
            }
            traces[ti].allocated_fees_cents -= take_f;
            traces[ti].net_applied_cents = (traces[ti].net_applied_cents - take_f).max(0);
            rem -= take_f;
            rev_fees = checked_add_i64(rev_fees, take_f, "refundRevFees")?;
            taken_from_trace += take_f;
        }
        traces[ti].bill_allocations.retain(|a| a.total_cents > 0);
        if taken_from_trace > 0 {
            traces[ti].refunded_cents = checked_add_i64(traces[ti].refunded_cents, taken_from_trace, "traceRefunded")?;
            if !traces[ti].refunds.iter().any(|r| r.id == refund.id && r.effective_date == refund.effective_date) {
                traces[ti].refunds.push(refund.clone());
            }
        }
    }
    if linked_dep_id.is_none() && rem > 0 {
        // Standalone ad-hoc refund exceeding recorded prior traces (e.g. post-handoff loan):
        // deduct remaining overpayment if any, else restore directly to principal.
        let from_ov = rem.min((*total_overpayment_cents).max(0));
        *total_overpayment_cents -= from_ov;
        rem -= from_ov;
        if rem > 0 {
            rev_prin = checked_add_i64(rev_prin, rem, "adhocRefundPrin")?;
            rem = 0;
        }
    }
    if let Some(dep) = adhoc_dep {
        traces.push(DepositAllocationTrace {
            deposit_id: dep.id.clone(),
            effective_date: ref_date.to_iso(),
            channel: dep.channel.clone(),
            note: dep.note.clone(),
            gross_amount_cents: dep.amount_cents,
            refunded_cents: amt,
            net_applied_cents: 0,
            excess_to_principal_cents: 0,
            unallocated_excess_cents: 0,
            allocated_fees_cents: 0,
            allocated_interest_cents: 0,
            allocated_principal_cents: 0,
            loan_principal_before_cents: prin_before,
            loan_principal_after_cents: checked_add_i64(prin_before, rev_prin, "adhocPrinAfter")?,
            bills_touched: Vec::new(),
            bill_allocations: Vec::new(),
            refunds: vec![refund.clone()],
            active: true,
            applied_as_of_snapshot: true,
            held_until_due_date: None,
        });
    }
    let _ = rem;
    Ok((rev_prin, rev_int, rev_fees))
}

/// Rewrites each payment's bill lines with the interest and principal the payment really paid (#140).
/// A payment's interest goes on the first bill it covers, then the next; what each bill received in total doesn't change.
fn split_bill_lines_like_payments(bills: &mut [ServicingBill], traces: &mut [DepositAllocationTrace]) {
    let index: HashMap<u32, usize> = bills.iter().enumerate().map(|(i, b)| (b.bill_no, i)).collect();
    for t in traces.iter_mut() {
        let mut int_left = t.allocated_interest_cents.max(0);
        for a in &mut t.bill_allocations {
            let cash = a.allocated_interest_cents + a.allocated_principal_cents;
            let Some(b) = index.get(&a.bill_no).map(|&i| &mut bills[i]) else {
                continue;
            };
            let Some(line) = b.payments.iter_mut().find(|p| p.deposit_id == t.deposit_id) else {
                continue;
            };
            // Part of an interest-only bill's money may have moved to a later bill (#119): never move more than is there.
            let moved = (int_left.min(cash) - a.allocated_interest_cents)
                .clamp(-b.paid_interest_cents.max(0), b.paid_principal_cents.max(0));
            a.allocated_interest_cents += moved;
            a.allocated_principal_cents -= moved;
            int_left = (int_left - a.allocated_interest_cents).max(0);
            line.allocated_interest_cents += moved;
            line.allocated_principal_cents -= moved;
            b.paid_interest_cents += moved;
            b.paid_principal_cents -= moved;
        }
    }
}

/// The principal in what a bill still asks for: its unpaid fee and interest come first (#140, #145 Small #18).
fn open_principal(b: &ServicingBill) -> i64 {
    (b.remaining_due_cents
        - (b.scheduled_fees_cents - b.paid_fees_cents).max(0)
        - (b.scheduled_interest_cents - b.paid_interest_cents).max(0))
    .max(0)
}

/// Adds `interest` and `principal` of a payment to a bill, and to the payment's line for that bill (#140).
fn put_on_bill(
    b: &mut ServicingBill,
    deposit_id: &str,
    effective_date: &str,
    touched: &mut Vec<u32>,
    lines: &mut Vec<DepositBillAllocation>,
    interest: i64,
    principal: i64,
) {
    b.paid_interest_cents += interest;
    b.paid_principal_cents += principal;
    b.total_paid_cents += interest + principal;
    if !touched.contains(&b.bill_no) {
        touched.push(b.bill_no);
    }
    let i = lines.iter().position(|a| a.bill_no == b.bill_no).unwrap_or_else(|| {
        lines.push(DepositBillAllocation {
            bill_no: b.bill_no,
            due_date: b.due_date.clone(),
            allocated_fees_cents: 0,
            allocated_interest_cents: 0,
            allocated_principal_cents: 0,
            total_cents: 0,
            bill_remaining_after_cents: 0,
        });
        lines.len() - 1
    });
    let a = &mut lines[i];
    a.allocated_interest_cents += interest;
    a.allocated_principal_cents += principal;
    a.total_cents += interest + principal;
    b.payments.retain(|s| s.deposit_id != deposit_id);
    b.payments.push(BillPaymentSlice {
        deposit_id: deposit_id.to_string(),
        effective_date: effective_date.to_string(),
        allocated_fees_cents: a.allocated_fees_cents,
        allocated_interest_cents: a.allocated_interest_cents,
        allocated_principal_cents: a.allocated_principal_cents,
        total_cents: a.total_cents,
    });
    b.split_payment = b.payments.len() > 1;
}

/// `AMORTIZED`: a payoff also pays principal that no bill due by then asks for. That part goes on the later bills
/// it closed, oldest first; if the loan owes money again, those bills were rebuilt, and it goes on the bill of the
/// payment's own period (#140). Runs last and only fills in what was paid, so no amount owed can change.
fn put_closing_payments_on_bills(
    bills: &mut [ServicingBill],
    traces: &mut [DepositAllocationTrace],
    closing_deposits: &[String],
) {
    if closing_deposits.is_empty() {
        return;
    }
    for t in traces.iter_mut().filter(|t| closing_deposits.contains(&t.deposit_id)) {
        let listed = |f: fn(&DepositBillAllocation) -> i64| t.bill_allocations.iter().map(f).sum::<i64>();
        let mut int_left = (t.allocated_interest_cents - listed(|a| a.allocated_interest_cents)).max(0);
        let mut prin_left = (t.allocated_principal_cents
            - t.excess_to_principal_cents
            - listed(|a| a.allocated_principal_cents))
        .max(0);
        for b in bills.iter_mut() {
            let room = (b.total_due_cents - b.total_paid_cents - b.remaining_due_cents).max(0);
            let pi = int_left.min(room).min((b.scheduled_interest_cents - b.paid_interest_cents).max(0));
            let pp = prin_left.min(room - pi);
            if pi + pp > 0 {
                int_left -= pi;
                prin_left -= pp;
                put_on_bill(b, &t.deposit_id, &t.effective_date, &mut t.bills_touched, &mut t.bill_allocations, pi, pp);
            }
        }
        if int_left + prin_left > 0 {
            let own = bills
                .iter()
                .position(|b| b.due_date >= t.effective_date)
                .unwrap_or(bills.len().saturating_sub(1));
            let listed_prin: i64 = bills
                .iter()
                .map(|b| b.scheduled_principal_cents - b.balance_mod_cents)
                .sum();
            let missing = (bills.first().map_or(0, |b| b.opening_balance_cents) - listed_prin).max(0);
            if let Some(b) = bills.get_mut(own) {
                b.scheduled_interest_cents += int_left;
                b.scheduled_principal_cents += prin_left.min(missing);
                b.total_due_cents += int_left + prin_left;
                if b.opening_balance_cents == 0 && b.balance_mod_cents == 0 {
                    b.opening_balance_cents = b.closing_balance_cents + b.scheduled_principal_cents;
                }
                put_on_bill(
                    b,
                    &t.deposit_id,
                    &t.effective_date,
                    &mut t.bills_touched,
                    &mut t.bill_allocations,
                    int_left,
                    prin_left,
                );
            }
        }
    }
}

/// Synchronize `bills[].payments` and `depositTraces[].billAllocations` whenever `move_io_overpaid`
/// shifted cash off an interest-only bill onto later bills (#145 Small #20).
fn sync_bill_payment_slices_to_totals(
    bills: &mut [ServicingBill],
    traces: &mut [DepositAllocationTrace],
) {
    let mut carry: Vec<(String, String, i64)> = Vec::new();
    let mut trace_idx: HashMap<String, usize> = HashMap::new();
    for (ti, t) in traces.iter().enumerate() {
        trace_idx.insert(t.deposit_id.clone(), ti);
    }
    for b in bills.iter_mut() {
        let bill_no = b.bill_no;
        let due_date = b.due_date.clone();
        // 1. Apply any carried IO overpayment slices from earlier bills up to this bill's gap.
        let mut slice_sum: i64 = b.payments.iter().map(|p| p.total_cents).sum();
        if slice_sum < b.total_paid_cents && !carry.is_empty() {
            let mut need = b.total_paid_cents - slice_sum;
            let mut ci = 0usize;
            while ci < carry.len() && need > 0 {
                let take = need.min(carry[ci].2);
                if take > 0 {
                    let (dep_id, eff_date) = (carry[ci].0.clone(), carry[ci].1.clone());
                    let cur_i: i64 = b.payments.iter().map(|p| p.allocated_interest_cents).sum();
                    let cur_p: i64 = b.payments.iter().map(|p| p.allocated_principal_cents).sum();
                    let pi = take.min((b.paid_interest_cents - cur_i).max(0));
                    let pp = (take - pi).min((b.paid_principal_cents - cur_p).max(0));
                    let pf = take - pi - pp;
                    if let Some(s) = b.payments.iter_mut().find(|s| s.deposit_id == dep_id) {
                        s.allocated_fees_cents += pf;
                        s.allocated_interest_cents += pi;
                        s.allocated_principal_cents += pp;
                        s.total_cents += take;
                    } else {
                        b.payments.push(BillPaymentSlice {
                            deposit_id: dep_id.clone(),
                            effective_date: eff_date,
                            allocated_fees_cents: pf,
                            allocated_interest_cents: pi,
                            allocated_principal_cents: pp,
                            total_cents: take,
                        });
                    }
                    if let Some(&ti) = trace_idx.get(&dep_id) {
                        let t = &mut traces[ti];
                        if !t.bills_touched.contains(&bill_no) {
                            t.bills_touched.push(bill_no);
                        }
                        if let Some(a) = t.bill_allocations.iter_mut().find(|a| a.bill_no == bill_no) {
                            a.allocated_fees_cents += pf;
                            a.allocated_interest_cents += pi;
                            a.allocated_principal_cents += pp;
                            a.total_cents += take;
                            a.bill_remaining_after_cents = b.remaining_due_cents;
                        } else {
                            t.bill_allocations.push(DepositBillAllocation {
                                bill_no,
                                due_date: due_date.clone(),
                                allocated_fees_cents: pf,
                                allocated_interest_cents: pi,
                                allocated_principal_cents: pp,
                                total_cents: take,
                                bill_remaining_after_cents: b.remaining_due_cents,
                            });
                        }
                    }
                    carry[ci].2 -= take;
                    need -= take;
                }
                if carry[ci].2 == 0 {
                    carry.remove(ci);
                } else {
                    ci += 1;
                }
            }
            b.split_payment = b.payments.len() > 1;
            slice_sum = b.payments.iter().map(|p| p.total_cents).sum();
        }
        // 2. Trim any excess slices off this bill (from `move_io_overpaid`) and carry them forward.
        if slice_sum > b.total_paid_cents && !b.payments.is_empty() {
            let mut excess = slice_sum - b.total_paid_cents;
            while excess > 0 {
                let Some(last_pos) = b.payments.iter().rposition(|p| p.total_cents > 0) else {
                    break;
                };
                let take = excess.min(b.payments[last_pos].total_cents);
                let dep_id = b.payments[last_pos].deposit_id.clone();
                let eff_date = b.payments[last_pos].effective_date.clone();
                let cut_i = take.min(b.payments[last_pos].allocated_interest_cents.max(0));
                let cut_p = (take - cut_i).min(b.payments[last_pos].allocated_principal_cents.max(0));
                let cut_f = take - cut_i - cut_p;
                b.payments[last_pos].allocated_interest_cents -= cut_i;
                b.payments[last_pos].allocated_principal_cents -= cut_p;
                b.payments[last_pos].allocated_fees_cents -= cut_f;
                b.payments[last_pos].total_cents -= take;
                if b.payments[last_pos].total_cents == 0 {
                    b.payments.remove(last_pos);
                }
                if let Some(&ti) = trace_idx.get(&dep_id) {
                    let t = &mut traces[ti];
                    if let Some(a) = t.bill_allocations.iter_mut().find(|a| a.bill_no == bill_no) {
                        a.allocated_interest_cents -= cut_i;
                        a.allocated_principal_cents -= cut_p;
                        a.allocated_fees_cents -= cut_f;
                        a.total_cents -= take;
                        a.bill_remaining_after_cents = b.remaining_due_cents;
                    }
                    t.bill_allocations.retain(|a| a.total_cents > 0);
                }
                carry.push((dep_id, eff_date, take));
                excess -= take;
            }
            b.split_payment = b.payments.len() > 1;
        }
    }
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
    if can_use_payoff_fast_path(input, from, through) {
        let mut fast_in = input.clone();
        fast_in.snapshot_date = from.to_iso();
        fast_in.include = Some(vec![ServicingReportSection::Summary]);
        let mut fast_days: Option<Vec<PayoffScheduleDay>> = None;
        let _ = evaluate_servicing_loan_inner(
            &fast_in,
            true,
            Some((through, &mut fast_days)),
            None,
        )?;
        if let Some(days) = fast_days {
            return Ok(PayoffScheduleReport {
                core_version: env!("CARGO_PKG_VERSION").to_string(),
                loan_id: input.id.clone(),
                from_date: from.to_iso(),
                through_date: through.to_iso(),
                days,
            });
        }
    }
    let mut days = Vec::with_capacity((span + 1) as usize);
    for offset in 0..=span {
        let d = from.add_days(offset);
        let mut cloned = input.clone();
        cloned.snapshot_date = d.to_iso();
        cloned.include = Some(vec![ServicingReportSection::Summary]);
        let rep = evaluate_servicing_loan_with_opts(&cloned, true)?;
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

/// Evaluate a batch of servicing loans in one call, returning per-loan `OK` / `ERROR` items and portfolio totals without aborting (#40, #90).
pub fn evaluate_servicing_portfolio(inputs: &[ServicingLoanInput]) -> ServicingPortfolioReport {
    evaluate_servicing_portfolio_with_options(inputs, None)
}

/// Evaluate a batch of servicing loans with optional section projection (`include`) and portfolio roll-up totals (#90).
pub fn evaluate_servicing_portfolio_with_options(
    inputs: &[ServicingLoanInput],
    options: Option<&ServicingPortfolioOptions>,
) -> ServicingPortfolioReport {
    let mut items = Vec::with_capacity(inputs.len());
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    let mut totals = ServicingPortfolioTotals::default();
    let batch_include = options.and_then(|o| o.include.as_ref());
    for inp in inputs {
        let mut owned;
        let target: &ServicingLoanInput = if let Some(inc) = batch_include {
            if inp.include.is_none() {
                owned = inp.clone();
                owned.include = Some(inc.clone());
                &owned
            } else {
                inp
            }
        } else {
            inp
        };
        match evaluate_servicing_loan(target) {
            Ok(rep) => {
                succeeded += 1;
                totals.loan_count += 1;
                totals.remaining_principal_cents = totals
                    .remaining_principal_cents
                    .saturating_add(rep.summary.remaining_principal_cents);
                totals.set_aside_cents = totals
                    .set_aside_cents
                    .saturating_add(rep.summary.set_aside_cents);
                totals.accrued_interest_cents = totals
                    .accrued_interest_cents
                    .saturating_add(rep.summary.accrued_interest_to_snapshot_cents);
                totals.unpaid_fees_cents = totals
                    .unpaid_fees_cents
                    .saturating_add(rep.summary.unpaid_fees_cents);
                totals.total_past_due_cents = totals
                    .total_past_due_cents
                    .saturating_add(rep.summary.total_past_due_cents);
                totals.payoff_quote_cents = totals
                    .payoff_quote_cents
                    .saturating_add(rep.summary.payoff_quote_cents);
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
        totals,
        items,
    }
}

/// Evaluate a batch of raw JSON loan values so one malformed/misspelled/wrong-type loan NEVER aborts the portfolio (#103).
pub fn evaluate_servicing_portfolio_values(
    values: &[serde_json::Value],
    options: Option<&ServicingPortfolioOptions>,
) -> ServicingPortfolioReport {
    let mut items = Vec::with_capacity(values.len());
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    let mut totals = ServicingPortfolioTotals::default();
    let batch_include = options.and_then(|o| o.include.as_ref());

    for (idx, val) in values.iter().enumerate() {
        let fallback_id = val
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("loans[{}]", idx));
        match diagnose_json_value_error::<ServicingLoanInput>(val, &format!("{} (index {})", fallback_id, idx)) {
            Ok(mut inp) => {
                if inp.include.is_none() {
                    if let Some(inc) = batch_include {
                        inp.include = Some(inc.clone());
                    }
                }
                match evaluate_servicing_loan(&inp) {
                    Ok(rep) => {
                        succeeded += 1;
                        totals.loan_count += 1;
                        totals.remaining_principal_cents = totals
                            .remaining_principal_cents
                            .saturating_add(rep.summary.remaining_principal_cents);
                        totals.set_aside_cents = totals
                            .set_aside_cents
                            .saturating_add(rep.summary.set_aside_cents);
                        totals.accrued_interest_cents = totals
                            .accrued_interest_cents
                            .saturating_add(rep.summary.accrued_interest_to_snapshot_cents);
                        totals.unpaid_fees_cents = totals
                            .unpaid_fees_cents
                            .saturating_add(rep.summary.unpaid_fees_cents);
                        totals.total_past_due_cents = totals
                            .total_past_due_cents
                            .saturating_add(rep.summary.total_past_due_cents);
                        totals.payoff_quote_cents = totals
                            .payoff_quote_cents
                            .saturating_add(rep.summary.payoff_quote_cents);
                        items.push(ServicingPortfolioItem::Ok {
                            loan_id: inp.id,
                            report: Box::new(rep),
                        });
                    }
                    Err(e) => {
                        failed += 1;
                        items.push(ServicingPortfolioItem::Error {
                            loan_id: if inp.id.is_empty() { fallback_id } else { inp.id },
                            error: e,
                        });
                    }
                }
            }
            Err(detail) => {
                failed += 1;
                items.push(ServicingPortfolioItem::Error {
                    loan_id: fallback_id,
                    error: detail,
                });
            }
        }
    }

    ServicingPortfolioReport {
        core_version: env!("CARGO_PKG_VERSION").to_string(),
        total_loans: values.len(),
        succeeded,
        failed,
        totals,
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

// ==================== ISSUE #89: MONTH-END TOTALS & CLOSED-MONTH CORRECTIONS ====================

/// Activity or prior-period correction breakdown for one ledger bucket (principal, interest, or fees) (#89).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthEndBucketActivity {
    pub charged_cents: i64,
    pub paid_cents: i64,
    pub forgiven_cents: i64,
    pub waived_cents: i64,
    pub refunded_cents: i64,
    pub corrected_cents: i64,
    /// Exact net change: `charged - paid - forgiven - waived + corrected`.
    pub net_change_cents: i64,
}

impl MonthEndBucketActivity {
    fn add_assign(&mut self, other: &Self) -> Result<(), String> {
        self.charged_cents = checked_add_i64(self.charged_cents, other.charged_cents, "monthEnd.charged")?;
        self.paid_cents = checked_add_i64(self.paid_cents, other.paid_cents, "monthEnd.paid")?;
        self.forgiven_cents = checked_add_i64(self.forgiven_cents, other.forgiven_cents, "monthEnd.forgiven")?;
        self.waived_cents = checked_add_i64(self.waived_cents, other.waived_cents, "monthEnd.waived")?;
        self.refunded_cents = checked_add_i64(self.refunded_cents, other.refunded_cents, "monthEnd.refunded")?;
        self.corrected_cents = checked_add_i64(self.corrected_cents, other.corrected_cents, "monthEnd.corrected")?;
        self.net_change_cents = checked_add_i64(self.net_change_cents, other.net_change_cents, "monthEnd.netChange")?;
        Ok(())
    }
}

/// Complete roll-forward for one ledger bucket: `opening + corrections.netChange + activity.netChange == closing` (#89).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthEndBucketRollforward {
    pub opening_cents: i64,
    pub corrections: MonthEndBucketActivity,
    pub activity: MonthEndBucketActivity,
    pub closing_cents: i64,
}

impl MonthEndBucketRollforward {
    fn add_assign(&mut self, other: &Self) -> Result<(), String> {
        self.opening_cents = checked_add_i64(self.opening_cents, other.opening_cents, "monthEnd.opening")?;
        self.corrections.add_assign(&other.corrections)?;
        self.activity.add_assign(&other.activity)?;
        self.closing_cents = checked_add_i64(self.closing_cents, other.closing_cents, "monthEnd.closing")?;
        Ok(())
    }
}

/// Input for `month_end_totals` (#89).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MonthEndTotalsInput {
    pub loan: ServicingLoanInput,
    pub from: String,
    pub through: String,
    #[serde(default)]
    pub entered_through: Option<String>,
}

/// Accounting roll-forward report for a single loan over `[from, through]` (#89).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthEndTotalsReport {
    pub core_version: String,
    pub loan_id: String,
    pub from: String,
    pub through: String,
    pub entered_through: String,
    pub principal: MonthEndBucketRollforward,
    pub interest: MonthEndBucketRollforward,
    pub fees: MonthEndBucketRollforward,
}

/// Input for `month_end_portfolio_totals` (#89).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MonthEndPortfolioTotalsInput {
    pub loans: Vec<serde_json::Value>,
    pub from: String,
    pub through: String,
    #[serde(default)]
    pub entered_through: Option<String>,
}

/// Per-loan outcome inside `MonthEndPortfolioTotalsReport` (#89).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MonthEndPortfolioItem {
    #[serde(rename_all = "camelCase")]
    Ok {
        loan_id: String,
        report: Box<MonthEndTotalsReport>,
    },
    #[serde(rename_all = "camelCase")]
    Error {
        loan_id: String,
        error: String,
    },
}

/// Portfolio-wide month-end totals roll-forward (#89).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthEndPortfolioTotalsReport {
    pub core_version: String,
    pub from: String,
    pub through: String,
    pub entered_through: String,
    pub total_loans: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub principal: MonthEndBucketRollforward,
    pub interest: MonthEndBucketRollforward,
    pub fees: MonthEndBucketRollforward,
    pub items: Vec<MonthEndPortfolioItem>,
}

#[derive(Clone, Copy, Default)]
struct MonthEndSnapshotState {
    prin_bal: i64,
    prin_paid: i64,
    prin_forgiven: i64,
    prin_refunded: i64,
    prin_corrected: i64,
    int_bal: i64,
    int_paid: i64,
    int_forgiven: i64,
    int_corrected: i64,
    fee_bal: i64,
    fee_paid: i64,
    fee_waived: i64,
}

fn eval_month_end_snapshot_state(
    loan: &ServicingLoanInput,
    snap: Ymd,
    known_on: Ymd,
    effective_start: Ymd,
) -> Result<MonthEndSnapshotState, String> {
    if snap < effective_start {
        return Ok(MonthEndSnapshotState::default());
    }
    let mut cloned = loan.clone();
    cloned.snapshot_date = snap.to_iso();
    cloned.as_known_on_date = Some(known_on.to_iso());
    cloned.include = Some(vec![
        ServicingReportSection::Summary,
        ServicingReportSection::FeeLedger,
    ]);
    let rep = evaluate_servicing_loan_with_opts(&cloned, true)?;
    let s = &rep.summary;

    // Extract cumulative forgiven principal/interest (bounded by total_forgiven_cents)
    let mut forg_p = 0i64;
    let mut forg_i = 0i64;
    for ch in &loan.changes {
        if let ServicingChange::Forgive {
            effective_date,
            entered_date,
            principal_cents,
            interest_cents,
            ..
        } = ch
        {
            if let Some(ed) = Ymd::parse(effective_date) {
                if ed <= snap && event_known_on(entered_date, Some(known_on))? {
                    forg_p = checked_add_i64(forg_p, *principal_cents, "monthEndForgivePrin")?;
                    forg_i = checked_add_i64(forg_i, *interest_cents, "monthEndForgiveInt")?;
                }
            }
        }
    }
    let total_forg_input = forg_p.saturating_add(forg_i);
    if total_forg_input > s.total_forgiven_cents && total_forg_input > 0 {
        let cap_p = forg_p.min(s.total_forgiven_cents);
        let cap_i = (s.total_forgiven_cents - cap_p).max(0);
        forg_p = cap_p;
        forg_i = cap_i;
    }

    let mut waived_fees = 0i64;
    for f in &rep.fee_ledger {
        if f.waived_date.is_some() && f.remaining_unpaid_cents == 0 {
            waived_fees = checked_add_i64(
                waived_fees,
                (f.amount_cents - f.paid_cents).max(0),
                "monthEndWaivedFees",
            )?;
        }
    }

    let mut bal_mod_sum = 0i64;
    for bm in &loan.balance_modifications {
        if let Some(ed) = Ymd::parse(&bm.effective_date) {
            if ed <= snap && event_known_on(&bm.entered_date, Some(known_on))? {
                bal_mod_sum = checked_add_i64(bal_mod_sum, bm.amount_cents, "monthEndBalMod")?;
            }
        }
    }

    Ok(MonthEndSnapshotState {
        prin_bal: checked_add_i64(s.remaining_principal_cents, s.set_aside_cents, "monthEndPrinBal")?,
        prin_paid: s.total_paid_principal_cents,
        prin_forgiven: checked_add_i64(forg_p, s.written_off_small_balance_cents, "monthEndPrinForg")?,
        prin_refunded: s.total_refunded_cents,
        prin_corrected: bal_mod_sum,
        int_bal: checked_sub_i64(
            checked_sub_i64(
                s.accrued_interest_to_snapshot_cents,
                s.unearned_interest_paid_cents,
                "monthEndIntBal",
            )?,
            if rep.highlights.is_paid_in_full {
                0
            } else {
                s.unused_interest_credit_cents
            },
            "monthEndIntBal",
        )?,
        int_paid: s.total_paid_interest_cents,
        int_forgiven: forg_i,
        int_corrected: s.total_interest_adjustments_cents,
        fee_bal: s.unpaid_fees_cents,
        fee_paid: s.total_paid_fees_cents,
        fee_waived: waived_fees,
    })
}

#[allow(clippy::too_many_arguments)]
fn diff_bucket_activity(
    bal_a: i64,
    paid_a: i64,
    forg_a: i64,
    waiv_a: i64,
    ref_a: i64,
    corr_a: i64,
    bal_b: i64,
    paid_b: i64,
    forg_b: i64,
    waiv_b: i64,
    ref_b: i64,
    corr_b: i64,
) -> Result<MonthEndBucketActivity, String> {
    let net_change_cents = checked_sub_i64(bal_b, bal_a, "monthEndNet")?;
    let paid_cents = checked_sub_i64(paid_b, paid_a, "monthEndPaid")?;
    let forgiven_cents = checked_sub_i64(forg_b, forg_a, "monthEndForg")?;
    let waived_cents = checked_sub_i64(waiv_b, waiv_a, "monthEndWaiv")?;
    let refunded_cents = checked_sub_i64(ref_b, ref_a, "monthEndRef")?;
    let corrected_cents = checked_sub_i64(corr_b, corr_a, "monthEndCorr")?;
    // Identity: net_change = charged - paid - forgiven - waived + corrected
    //        => charged    = net_change + paid + forgiven + waived - corrected
    let charged_cents = checked_sub_i64(
        checked_add_i64(
            checked_add_i64(
                checked_add_i64(net_change_cents, paid_cents, "monthEndChg")?,
                forgiven_cents,
                "monthEndChg",
            )?,
            waived_cents,
            "monthEndChg",
        )?,
        corrected_cents,
        "monthEndChg",
    )?;
    Ok(MonthEndBucketActivity {
        charged_cents,
        paid_cents,
        forgiven_cents,
        waived_cents,
        refunded_cents,
        corrected_cents,
        net_change_cents,
    })
}

/// Compute telescoping month-end accounting totals over `[from, through]`, keeping prior-period
/// corrections (`asKnownOnDate` changes dated before `from` but entered after it) strictly separate
/// from current-period activity (#89).
pub fn month_end_totals(input: &MonthEndTotalsInput) -> Result<MonthEndTotalsReport, String> {
    let from = Ymd::parse(&input.from).ok_or_else(|| format!("Invalid from date: {}", input.from))?;
    let through =
        Ymd::parse(&input.through).ok_or_else(|| format!("Invalid through date: {}", input.through))?;
    if through < from {
        return Err(format!("through ({}) must be on or after from ({})", through, from));
    }
    let entered_through = match &input.entered_through {
        Some(s) if !s.trim().is_empty() => {
            Ymd::parse(s).ok_or_else(|| format!("Invalid enteredThrough date: {}", s))?
        }
        _ => through,
    };
    let effective_start = if let Some(ref op) = input.loan.opening {
        Ymd::parse(&op.as_of).ok_or_else(|| format!("Invalid opening.asOf date: {}", op.as_of))?
    } else {
        Ymd::parse(&input.loan.start_date)
            .ok_or_else(|| format!("Invalid startDate: {}", input.loan.start_date))?
    };

    let prev_close = from.add_days(-1);
    let st_a = eval_month_end_snapshot_state(&input.loan, prev_close, prev_close, effective_start)?;
    let st_b = if !has_late_entered_event(&input.loan, prev_close, entered_through) {
        st_a
    } else {
        eval_month_end_snapshot_state(&input.loan, prev_close, entered_through, effective_start)?
    };
    let st_c = eval_month_end_snapshot_state(&input.loan, through, entered_through, effective_start)?;

    let principal = MonthEndBucketRollforward {
        opening_cents: st_a.prin_bal,
        corrections: diff_bucket_activity(
            st_a.prin_bal,
            st_a.prin_paid,
            st_a.prin_forgiven,
            0,
            st_a.prin_refunded,
            st_a.prin_corrected,
            st_b.prin_bal,
            st_b.prin_paid,
            st_b.prin_forgiven,
            0,
            st_b.prin_refunded,
            st_b.prin_corrected,
        )?,
        activity: diff_bucket_activity(
            st_b.prin_bal,
            st_b.prin_paid,
            st_b.prin_forgiven,
            0,
            st_b.prin_refunded,
            st_b.prin_corrected,
            st_c.prin_bal,
            st_c.prin_paid,
            st_c.prin_forgiven,
            0,
            st_c.prin_refunded,
            st_c.prin_corrected,
        )?,
        closing_cents: st_c.prin_bal,
    };

    let interest = MonthEndBucketRollforward {
        opening_cents: st_a.int_bal,
        corrections: diff_bucket_activity(
            st_a.int_bal,
            st_a.int_paid,
            st_a.int_forgiven,
            0,
            0,
            st_a.int_corrected,
            st_b.int_bal,
            st_b.int_paid,
            st_b.int_forgiven,
            0,
            0,
            st_b.int_corrected,
        )?,
        activity: diff_bucket_activity(
            st_b.int_bal,
            st_b.int_paid,
            st_b.int_forgiven,
            0,
            0,
            st_b.int_corrected,
            st_c.int_bal,
            st_c.int_paid,
            st_c.int_forgiven,
            0,
            0,
            st_c.int_corrected,
        )?,
        closing_cents: st_c.int_bal,
    };

    let fees = MonthEndBucketRollforward {
        opening_cents: st_a.fee_bal,
        corrections: diff_bucket_activity(
            st_a.fee_bal,
            st_a.fee_paid,
            0,
            st_a.fee_waived,
            0,
            0,
            st_b.fee_bal,
            st_b.fee_paid,
            0,
            st_b.fee_waived,
            0,
            0,
        )?,
        activity: diff_bucket_activity(
            st_b.fee_bal,
            st_b.fee_paid,
            0,
            st_b.fee_waived,
            0,
            0,
            st_c.fee_bal,
            st_c.fee_paid,
            0,
            st_c.fee_waived,
            0,
            0,
        )?,
        closing_cents: st_c.fee_bal,
    };

    Ok(MonthEndTotalsReport {
        core_version: env!("CARGO_PKG_VERSION").to_string(),
        loan_id: input.loan.id.clone(),
        from: from.to_iso(),
        through: through.to_iso(),
        entered_through: entered_through.to_iso(),
        principal,
        interest,
        fees,
    })
}

/// Compute portfolio-wide month-end accounting totals across a batch of loans without aborting on bad records (#89, #103).
pub fn month_end_portfolio_totals(
    input: &MonthEndPortfolioTotalsInput,
) -> Result<MonthEndPortfolioTotalsReport, String> {
    let from = Ymd::parse(&input.from).ok_or_else(|| format!("Invalid from date: {}", input.from))?;
    let through =
        Ymd::parse(&input.through).ok_or_else(|| format!("Invalid through date: {}", input.through))?;
    if through < from {
        return Err(format!("through ({}) must be on or after from ({})", through, from));
    }
    let entered_through = match &input.entered_through {
        Some(s) if !s.trim().is_empty() => {
            Ymd::parse(s).ok_or_else(|| format!("Invalid enteredThrough date: {}", s))?
        }
        _ => through,
    };

    let mut items = Vec::with_capacity(input.loans.len());
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    let mut principal = MonthEndBucketRollforward::default();
    let mut interest = MonthEndBucketRollforward::default();
    let mut fees = MonthEndBucketRollforward::default();

    for (idx, val) in input.loans.iter().enumerate() {
        let fallback_id = val
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("loans[{}]", idx));
        match diagnose_json_value_error::<ServicingLoanInput>(val, &format!("{} (index {})", fallback_id, idx)) {
            Ok(loan) => {
                let lid = if loan.id.is_empty() { fallback_id.clone() } else { loan.id.clone() };
                let req = MonthEndTotalsInput {
                    loan,
                    from: from.to_iso(),
                    through: through.to_iso(),
                    entered_through: Some(entered_through.to_iso()),
                };
                match month_end_totals(&req) {
                    Ok(rep) => {
                        principal.add_assign(&rep.principal)?;
                        interest.add_assign(&rep.interest)?;
                        fees.add_assign(&rep.fees)?;
                        succeeded += 1;
                        items.push(MonthEndPortfolioItem::Ok {
                            loan_id: lid,
                            report: Box::new(rep),
                        });
                    }
                    Err(e) => {
                        failed += 1;
                        items.push(MonthEndPortfolioItem::Error {
                            loan_id: lid,
                            error: e,
                        });
                    }
                }
            }
            Err(detail) => {
                failed += 1;
                items.push(MonthEndPortfolioItem::Error {
                    loan_id: fallback_id,
                    error: detail,
                });
            }
        }
    }

    Ok(MonthEndPortfolioTotalsReport {
        core_version: env!("CARGO_PKG_VERSION").to_string(),
        from: from.to_iso(),
        through: through.to_iso(),
        entered_through: entered_through.to_iso(),
        total_loans: input.loans.len(),
        succeeded,
        failed,
        principal,
        interest,
        fees,
        items,
    })
}

// ==================== ISSUE #94: PARTICIPATION / OWNER PAYMENT SPLITTING ====================

/// Ownership slice over an optional `[from, until]` date window (shares on any payment date must sum to 10,000 bps = 100%) (#94).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwnerShareSpec {
    pub id: String,
    pub share_bps: i64,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub until: Option<String>,
}

/// Optional explicit cash-flow item for `split_between_owners` (used when splitting returned/reversed cash flows directly, #94).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwnerSplitCashFlow {
    pub deposit_id: String,
    pub effective_date: String,
    pub fees_cents: i64,
    pub interest_cents: i64,
    pub principal_cents: i64,
    #[serde(default)]
    pub principal_before_cents: Option<i64>,
    #[serde(default)]
    pub days_in_period: Option<i64>,
}

/// Recipient of payment fees in `split_between_owners` (#121).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OwnerSplitFeesRecipient {
    #[default]
    Owners,
    Servicer,
}

/// Input for `split_between_owners` (#94, #121).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SplitBetweenOwnersInput {
    #[serde(default)]
    pub report: Option<ServicingEvaluationReport>,
    /// Optional explicit payment/reversal rows (if omitted, extracted from `report.depositTraces`).
    #[serde(default)]
    pub payments: Vec<OwnerSplitCashFlow>,
    pub owners: Vec<OwnerShareSpec>,
    /// Optional annual servicing fee strip in basis points (e.g. `100` = 1% annual on balance, deducted from interest before splitting).
    #[serde(default)]
    pub servicing_fee_annual_bps: Option<i64>,
    /// Optional annual servicing fee strip in percent (e.g. `1.0` = 1% annual on balance).
    #[serde(default)]
    pub servicing_fee_annual_pct: Option<f64>,
    /// Optional day-count base for servicing fee strip (default `365`, or derived from `servicingFeeConvention`).
    #[serde(default)]
    pub servicing_fee_year_days: Option<u32>,
    /// Optional day-count convention for servicing fee strip accrual (e.g. `THIRTY_360` for 1/12 monthly strip, #121).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub servicing_fee_convention: Option<DayCountConvention>,
    /// Who receives payment fees (`OWNERS` default, or `SERVICER`, #121).
    #[serde(default)]
    pub late_fees_to: OwnerSplitFeesRecipient,
    /// Rounding mode for cumulative share allocation (default `ROUND_HALF_UP`).
    #[serde(default)]
    pub rounding_mode: Option<RoundingMode>,
}

/// One owner's exact cent share of one payment (#94).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnerPaymentShare {
    pub owner_id: String,
    pub share_bps: i64,
    pub fees_cents: i64,
    pub interest_cents: i64,
    pub principal_cents: i64,
    pub total_cents: i64,
}

/// Split result for one payment row (#94).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnerSplitPaymentRow {
    pub deposit_id: String,
    pub effective_date: String,
    pub fees_cents: i64,
    pub servicer_fees_cents: i64,
    pub gross_interest_cents: i64,
    pub servicing_fee_cents: i64,
    pub net_interest_cents: i64,
    pub principal_cents: i64,
    pub shares: Vec<OwnerPaymentShare>,
}

/// Lifetime totals for one owner across all payments (#94).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnerTotalSummary {
    pub owner_id: String,
    pub fees_cents: i64,
    pub interest_cents: i64,
    pub principal_cents: i64,
    pub total_cents: i64,
}

/// Full report returned by `split_between_owners` (#94).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitBetweenOwnersReport {
    pub core_version: String,
    pub loan_id: String,
    pub total_servicing_fee_cents: i64,
    pub total_servicer_fees_cents: i64,
    pub payments: Vec<OwnerSplitPaymentRow>,
    pub owner_totals: Vec<OwnerTotalSummary>,
}

/// Split every payment's fees, interest (net of optional servicing strip), and principal across
/// participating owners using exact cumulative running-total allocation so parts ALWAYS sum to the
/// payment and no owner ever drifts more than 1 cent from their exact cumulative share (#94).
pub fn split_between_owners(
    input: &SplitBetweenOwnersInput,
) -> Result<SplitBetweenOwnersReport, String> {
    if input.owners.is_empty() {
        return Err("owners must contain at least one owner".into());
    }
    let rm = input.rounding_mode.unwrap_or(RoundingMode::RoundHalfUp);
    let strip_m: i64 = if let Some(pct) = input.servicing_fee_annual_pct {
        if !pct.is_finite() || !(0.0..=100.0).contains(&pct) {
            return Err("servicingFeeAnnualPct must be finite and within 0..=100".into());
        }
        (pct * 10_000.0).round() as i64
    } else if let Some(bps) = input.servicing_fee_annual_bps {
        if !(0..=10_000).contains(&bps) {
            return Err("servicingFeeAnnualBps must be within 0..=10000".into());
        }
        bps * 100
    } else {
        0
    };
    let strip_year_days = input.servicing_fee_year_days.unwrap_or(365) as i128;
    if strip_year_days == 0 {
        return Err("servicingFeeYearDays must be positive".into());
    }

    struct ParsedOwner<'a> {
        id: &'a str,
        share_bps: i64,
        from: Option<Ymd>,
        until: Option<Ymd>,
    }
    let mut parsed_owners = Vec::with_capacity(input.owners.len());
    let mut all_owner_ids: Vec<String> = Vec::new();
    for o in &input.owners {
        if o.id.trim().is_empty() {
            return Err("Owner id must not be empty".into());
        }
        if !(0..=10_000).contains(&o.share_bps) {
            return Err(format!("Owner {} shareBps ({}) must be in 0..=10000", o.id, o.share_bps));
        }
        let from = match &o.from {
            Some(s) if !s.trim().is_empty() => {
                Some(Ymd::parse(s).ok_or_else(|| format!("Invalid owner {} from date: {}", o.id, s))?)
            }
            _ => None,
        };
        let until = match &o.until {
            Some(s) if !s.trim().is_empty() => {
                Some(Ymd::parse(s).ok_or_else(|| format!("Invalid owner {} until date: {}", o.id, s))?)
            }
            _ => None,
        };
        if let (Some(f), Some(u)) = (from, until) {
            if u < f {
                return Err(format!("Owner {} until ({}) precedes from ({})", o.id, u, f));
            }
        }
        if !all_owner_ids.iter().any(|x| x == &o.id) {
            all_owner_ids.push(o.id.clone());
        }
        parsed_owners.push(ParsedOwner {
            id: o.id.as_str(),
            share_bps: o.share_bps,
            from,
            until,
        });
    }

    // Build cash-flow list from explicit `payments` or `report.depositTraces`
    let (loan_id, first_period_start, rows_in): (String, Option<Ymd>, Vec<OwnerSplitCashFlow>) =
        if !input.payments.is_empty() {
            let lid = input
                .report
                .as_ref()
                .map(|r| r.loan_id.clone())
                .unwrap_or_else(|| "split".into());
            let ps = input
                .report
                .as_ref()
                .and_then(|r| r.bills.first())
                .and_then(|b| Ymd::parse(&b.period_start));
            (lid, ps, input.payments.clone())
        } else if let Some(ref rep) = input.report {
            let ps = rep.bills.first().and_then(|b| Ymd::parse(&b.period_start));
            let extracted = rep
                .deposit_traces
                .iter()
                .filter(|t| t.active && t.applied_as_of_snapshot)
                .map(|t| OwnerSplitCashFlow {
                    deposit_id: t.deposit_id.clone(),
                    effective_date: t.effective_date.clone(),
                    fees_cents: t.allocated_fees_cents,
                    interest_cents: t.allocated_interest_cents,
                    principal_cents: t.allocated_principal_cents,
                    principal_before_cents: Some(t.loan_principal_before_cents),
                    days_in_period: None,
                })
                .collect();
            (rep.loan_id.clone(), ps, extracted)
        } else {
            return Err("splitBetweenOwners requires either report or payments".into());
        };

    // Cumulative state per tranche key (active owner-id + share_bps slice) so mid-loan sales reset cleanly
    #[derive(Default)]
    struct TrancheCum {
        total_fees: i64,
        total_int: i64,
        total_prin: i64,
        owner_fees: Vec<i64>,
        owner_int: Vec<i64>,
        owner_prin: Vec<i64>,
    }
    let mut active_key: Vec<(String, i64)> = Vec::new();
    let mut tranche = TrancheCum::default();
    let mut lifetime: HashMap<String, (i64, i64, i64)> = HashMap::new();
    let mut prev_eff_opt: Option<Ymd> = first_period_start;
    // Balance x days that no servicing fee has been charged for yet (#121).
    let mut open_cent_days = 0i128;
    // What each payment was charged, so a returned payment gives back exactly that (#121).
    let mut charged: HashMap<String, (i128, i64)> = HashMap::new();
    let mut total_servicing_fee_cents = 0i64;
    let mut total_servicer_fees_cents = 0i64;
    let mut out_rows = Vec::with_capacity(rows_in.len());

    let allocate_bucket = |cum_total: &mut i64,
                           prev_owners: &mut [i64],
                           delta_amt: i64,
                           shares: &[(&str, i64)]|
     -> Result<Vec<i64>, String> {
        *cum_total = checked_add_i64(*cum_total, delta_amt, "ownerSplitCumTotal")?;
        let mut used = 0i64;
        let mut bps_sum = 0i64;
        let mut deltas = Vec::with_capacity(shares.len());
        for (k, &(_, bps)) in shares.iter().enumerate() {
            bps_sum += bps;
            let up_to = i128_to_i64_checked(
                round_rational((*cum_total as i128).saturating_mul(bps_sum as i128), 10_000, rm),
                "ownerSplitUpTo",
            )?;
            let mine_cum = up_to - used;
            used = up_to;
            let d = mine_cum - prev_owners[k];
            prev_owners[k] = mine_cum;
            deltas.push(d);
        }
        Ok(deltas)
    };

    for cf in &rows_in {
        let eff = Ymd::parse(&cf.effective_date)
            .ok_or_else(|| format!("Invalid effectiveDate on {}: {}", cf.deposit_id, cf.effective_date))?;
        let mut active: Vec<(&str, i64)> = Vec::new();
        let mut seen_on_date: HashSet<&str> = HashSet::new();
        let mut sum_bps = 0i64;
        for o in &parsed_owners {
            let after_from = o.from.is_none_or(|f| eff >= f);
            let before_until = o.until.is_none_or(|u| eff <= u);
            if after_from && before_until {
                if !seen_on_date.insert(o.id) {
                    return Err(format!("Duplicate active owner {} on {}", o.id, eff));
                }
                sum_bps += o.share_bps;
                active.push((o.id, o.share_bps));
            }
        }
        if active.is_empty() || sum_bps != 10_000 {
            return Err(format!(
                "Active owner shares on {} must sum to 10000 bps (100%), got {} bps",
                eff, sum_bps
            ));
        }

        let new_key: Vec<(String, i64)> = active.iter().map(|&(id, b)| (id.to_string(), b)).collect();
        if new_key != active_key {
            active_key = new_key;
            tranche = TrancheCum {
                total_fees: 0,
                total_int: 0,
                total_prin: 0,
                owner_fees: vec![0; active.len()],
                owner_int: vec![0; active.len()],
                owner_prin: vec![0; active.len()],
            };
        }

        // Optional servicing strip kept out of interest (#121: carry uncharged balance-days and reverse exact prior fee)
        let balance = cf.principal_before_cents.map_or(0, |pb| pb.abs() as i128);
        let (since_prev, eff_year_days): (i64, i128) = match input.servicing_fee_convention {
            Some(conv) => {
                let d = prev_eff_opt
                    .map(|p| days_between_convention(p, eff, conv).max(0))
                    .unwrap_or(30);
                let yd = input
                    .servicing_fee_year_days
                    .map(|y| y as i128)
                    .unwrap_or_else(|| match conv {
                        DayCountConvention::Actual365 => 365,
                        DayCountConvention::ActualActual | DayCountConvention::ThirtyActual => {
                            days_in_year(eff.year) as i128
                        }
                        _ => 360,
                    });
                (d, yd)
            }
            None => (
                prev_eff_opt
                    .map(|p| p.days_between(eff).max(0))
                    .unwrap_or(30),
                strip_year_days,
            ),
        };
        let fee_den = eff_year_days.saturating_mul(1_000_000);
        let reversed = if cf.interest_cents < 0 {
            charged.remove(&cf.deposit_id)
        } else {
            None
        };
        let servicing_fee_cents = if let Some((cent_days, fee)) = reversed {
            open_cent_days = open_cent_days
                .saturating_add(cent_days)
                .saturating_add(balance.saturating_mul(since_prev.max(0) as i128));
            -fee
        } else {
            let days = cf.days_in_period.unwrap_or(since_prev).max(0) as i128;
            open_cent_days = open_cent_days.saturating_add(balance.saturating_mul(days));
            if strip_m > 0 && cf.interest_cents != 0 {
                let sign = if cf.interest_cents < 0 { -1i128 } else { 1i128 };
                let num = open_cent_days
                    .saturating_mul(strip_m as i128)
                    .saturating_mul(sign);
                let raw_strip = i128_to_i64_checked(
                    round_rational(num, fee_den, rm),
                    "servicingFeeStrip",
                )?;
                let fee = if cf.interest_cents > 0 {
                    raw_strip.clamp(0, cf.interest_cents)
                } else {
                    raw_strip.clamp(cf.interest_cents, 0)
                };
                // What this payment's interest didn't cover waits for the next payment.
                let used = if fee == raw_strip {
                    open_cent_days
                } else {
                    (fee.unsigned_abs() as i128).saturating_mul(fee_den) / (strip_m as i128)
                };
                open_cent_days = open_cent_days.saturating_sub(used);
                if cf.interest_cents > 0 {
                    charged.insert(cf.deposit_id.clone(), (used, fee));
                }
                fee
            } else {
                0
            }
        };
        total_servicing_fee_cents =
            checked_add_i64(total_servicing_fee_cents, servicing_fee_cents, "totalServicingFee")?;
        let net_interest_cents =
            checked_sub_i64(cf.interest_cents, servicing_fee_cents, "netInterestForOwners")?;

        let (servicer_fees_cents, owner_fees_to_split) =
            if input.late_fees_to == OwnerSplitFeesRecipient::Servicer {
                total_servicer_fees_cents =
                    checked_add_i64(total_servicer_fees_cents, cf.fees_cents, "totalServicerFees")?;
                (cf.fees_cents, 0)
            } else {
                (0, cf.fees_cents)
            };

        let fee_deltas = allocate_bucket(&mut tranche.total_fees, &mut tranche.owner_fees, owner_fees_to_split, &active)?;
        let int_deltas = allocate_bucket(&mut tranche.total_int, &mut tranche.owner_int, net_interest_cents, &active)?;
        let prin_deltas = allocate_bucket(&mut tranche.total_prin, &mut tranche.owner_prin, cf.principal_cents, &active)?;

        let mut shares = Vec::with_capacity(active.len());
        for (k, &(oid, bps)) in active.iter().enumerate() {
            let tot = fee_deltas[k] + int_deltas[k] + prin_deltas[k];
            let entry = lifetime.entry(oid.to_string()).or_insert((0, 0, 0));
            entry.0 = checked_add_i64(entry.0, fee_deltas[k], "ownerTotFees")?;
            entry.1 = checked_add_i64(entry.1, int_deltas[k], "ownerTotInt")?;
            entry.2 = checked_add_i64(entry.2, prin_deltas[k], "ownerTotPrin")?;
            shares.push(OwnerPaymentShare {
                owner_id: oid.to_string(),
                share_bps: bps,
                fees_cents: fee_deltas[k],
                interest_cents: int_deltas[k],
                principal_cents: prin_deltas[k],
                total_cents: tot,
            });
        }

        out_rows.push(OwnerSplitPaymentRow {
            deposit_id: cf.deposit_id.clone(),
            effective_date: cf.effective_date.clone(),
            fees_cents: cf.fees_cents,
            servicer_fees_cents,
            gross_interest_cents: cf.interest_cents,
            servicing_fee_cents,
            net_interest_cents,
            principal_cents: cf.principal_cents,
            shares,
        });
        prev_eff_opt = Some(eff);
    }

    let owner_totals = all_owner_ids
        .into_iter()
        .map(|oid| {
            let (f, i, p) = lifetime.get(&oid).copied().unwrap_or((0, 0, 0));
            OwnerTotalSummary {
                owner_id: oid,
                fees_cents: f,
                interest_cents: i,
                principal_cents: p,
                total_cents: f + i + p,
            }
        })
        .collect();

    Ok(SplitBetweenOwnersReport {
        core_version: env!("CARGO_PKG_VERSION").to_string(),
        loan_id,
        total_servicing_fee_cents,
        total_servicer_fees_cents,
        payments: out_rows,
        owner_totals,
    })
}

// ==================== ISSUE #99 (NICE-TO-HAVE): AFFORDABLE HARDSHIP MODIFICATION SOLVER ====================

/// Input for `find_modification_terms` (#99): lower rate first, then add payments, then set aside principal
/// until the borrower's target affordable payment is reached (within the configured policy limits).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FindModificationTermsInput {
    pub loan: ServicingLoanInput,
    pub effective_date: String,
    pub first_due_date: String,
    pub target_payment_cents: i64,
    #[serde(default)]
    pub min_annual_rate_pct: Option<f64>,
    #[serde(default)]
    pub max_added_payments: Option<u32>,
    #[serde(default)]
    pub max_total_payments: Option<u32>,
    #[serde(default)]
    pub max_set_aside_cents: Option<i64>,
    #[serde(default)]
    pub unpaid_interest: ModifyUnpaidInterestRule,
    #[serde(default)]
    pub past_due_bills: ModifyPastDueBillsRule,
    /// Optional rate granularity in basis points (default `1` = 0.01%).
    #[serde(default)]
    pub rate_step_bps: Option<i64>,
}

/// Recommended modification terms returned by `find_modification_terms` (#99).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FindModificationTermsReport {
    pub core_version: String,
    pub loan_id: String,
    pub reached_target: bool,
    pub target_payment_cents: i64,
    pub achieved_payment_cents: i64,
    pub annual_rate_pct: f64,
    pub payments: u32,
    pub new_principal_cents: i64,
    pub set_aside_cents: i64,
    pub last_due_date: String,
    pub last_payment_cents: i64,
    pub total_remaining_interest_cents: i64,
    /// Ready-to-apply `MODIFY` change that produces these exact terms in `evaluateServicingLoan`.
    pub proposed_change: ServicingChange,
}

/// Solve hardship modification terms from an affordable `targetPaymentCents` using standard waterfall
/// ordering: (1) lower rate down to `minAnnualRatePct`, (2) extend term up to `maxAddedPayments` /
/// `maxTotalPayments`, (3) set principal aside up to `maxSetAsideCents` (#99).
pub fn find_modification_terms(
    input: &FindModificationTermsInput,
) -> Result<FindModificationTermsReport, String> {
    let eff = Ymd::parse(&input.effective_date)
        .ok_or_else(|| format!("Invalid effectiveDate: {}", input.effective_date))?;
    let first_due = Ymd::parse(&input.first_due_date)
        .ok_or_else(|| format!("Invalid firstDueDate: {}", input.first_due_date))?;
    if first_due <= eff {
        return Err(format!(
            "firstDueDate ({}) must be after effectiveDate ({})",
            first_due, eff
        ));
    }
    if !(1..=MAX_MONETARY_CENTS).contains(&input.target_payment_cents) {
        return Err("targetPaymentCents must be positive and within bounds".into());
    }
    let step_bps = input.rate_step_bps.unwrap_or(1);
    if !(1..=1000).contains(&step_bps) {
        return Err("rateStepBps must be in 1..=1000".into());
    }
    let step_m = step_bps * 100;

    // Evaluate loan as of effective_date to get exact current balance, unpaid interest, rate, and remaining count
    let mut probe = input.loan.clone();
    probe.snapshot_date = eff.to_iso();
    probe.include = Some(vec![
        ServicingReportSection::Summary,
        ServicingReportSection::ClosingSnapshot,
        ServicingReportSection::Bills,
    ]);
    let base_rep = evaluate_servicing_loan_with_opts(&probe, true)?;
    let cur_prin = base_rep.summary.remaining_principal_cents;
    let cur_unpaid_int = base_rep.summary.accrued_interest_to_snapshot_cents;
    let mod_base_prin = match input.unpaid_interest {
        ModifyUnpaidInterestRule::AddToPrincipal => {
            checked_add_i64(cur_prin, cur_unpaid_int, "findModBasePrin")?
        }
        ModifyUnpaidInterestRule::Keep | ModifyUnpaidInterestRule::Forgive => cur_prin,
    };
    if mod_base_prin <= 0 {
        return Err("Loan has no positive principal remaining on effectiveDate".into());
    }
    let cur_rate_pct = base_rep
        .closing_snapshot
        .current_annual_rate_pct
        .unwrap_or_else(|| {
            input
                .loan
                .annual_rate_pct
                .unwrap_or((input.loan.annual_rate_bps as f64) / 100.0)
        });
    let cur_rate_m = (cur_rate_pct * 10_000.0).round() as i64;
    let min_rate_m = match input.min_annual_rate_pct {
        Some(p) => {
            if !p.is_finite() || !(0.0..=1000.0).contains(&p) {
                return Err("minAnnualRatePct must be finite and within 0..=1000".into());
            }
            ((p * 10_000.0).round() as i64).min(cur_rate_m)
        }
        None => cur_rate_m,
    };

    let freq = input.loan.payment_frequency;
    let max_freq = freq.max_payments();
    let base_n = base_rep.closing_snapshot.payments_left.max(1);
    let mut max_n = base_n.saturating_add(input.max_added_payments.unwrap_or(0));
    if let Some(cap) = input.max_total_payments {
        max_n = max_n.min(cap.max(base_n));
    }
    max_n = max_n.min(max_freq);
    let max_sa = input
        .max_set_aside_cents
        .unwrap_or(0)
        .clamp(0, (mod_base_prin - 1).max(0));

    let make_change = |sa: i64, rate_m: i64, n: u32| ServicingChange::Modify {
        id: "MOD_PROPOSED".into(),
        effective_date: eff.to_iso(),
        entered_date: None,
        first_due_date: first_due.to_iso(),
        annual_rate_bps: None,
        annual_rate_pct: Some((rate_m as f64) / 10_000.0),
        payments: Some(n),
        payment_cents: None,
        unpaid_interest: input.unpaid_interest,
        past_due_bills: input.past_due_bills,
        set_aside_cents: if sa > 0 { Some(sa) } else { None },
        ignore_floor: false,
        ignore_cap: false,
        reason: String::new(),
    };
    // Evaluate every candidate through the real MODIFY engine so search and agreement can never diverge (#120).
    let terms = |sa: i64, rate_m: i64, n: u32| -> Result<ServicingModificationRecord, String> {
        let mut cand = input.loan.clone();
        cand.snapshot_date = eff.to_iso();
        cand.changes.push(make_change(sa, rate_m, n));
        cand.include = Some(vec![ServicingReportSection::Modifications]);
        evaluate_servicing_loan_with_opts(&cand, true)?
            .modifications
            .last()
            .cloned()
            .ok_or_else(|| "Failed to evaluate proposed MODIFY agreement".to_string())
    };
    let calc_pmt = |sa: i64, rate_m: i64, n: u32| -> Result<i64, String> {
        Ok(terms(sa, rate_m, n)?.payment_cents)
    };

    let target = input.target_payment_cents;
    let mut chosen_rate_m = cur_rate_m;
    let mut chosen_n = base_n;
    let mut chosen_sa = 0i64;
    let mut reached = calc_pmt(0, chosen_rate_m, chosen_n)? <= target;

    // Step 1: Lower rate down to min_rate_m (choose highest rate that still hits target)
    if !reached && min_rate_m < cur_rate_m {
        if calc_pmt(0, min_rate_m, chosen_n)? <= target {
            let total_steps = ((cur_rate_m - min_rate_m) / step_m).max(1);
            let mut lo = 0i64;
            let mut hi = total_steps;
            let mut best = min_rate_m;
            while lo <= hi {
                let mid = lo + (hi - lo) / 2;
                let cand_r = (min_rate_m + mid * step_m).min(cur_rate_m);
                if calc_pmt(0, cand_r, chosen_n)? <= target {
                    best = cand_r;
                    lo = mid + 1;
                } else {
                    hi = mid - 1;
                }
            }
            chosen_rate_m = best;
            reached = true;
        } else {
            chosen_rate_m = min_rate_m;
        }
    }

    // Step 2: Add payments up to max_n (choose smallest n that hits target)
    if !reached && max_n > base_n {
        if calc_pmt(0, chosen_rate_m, max_n)? <= target {
            let mut lo = base_n;
            let mut hi = max_n;
            let mut best = max_n;
            while lo <= hi {
                let mid = lo + (hi - lo) / 2;
                if calc_pmt(0, chosen_rate_m, mid)? <= target {
                    best = mid;
                    hi = mid.saturating_sub(1);
                    if mid == 0 {
                        break;
                    }
                } else {
                    lo = mid + 1;
                }
            }
            chosen_n = best;
            reached = true;
        } else {
            chosen_n = max_n;
        }
    }

    // Step 3: Set principal aside up to max_sa (choose smallest set-aside that hits target)
    if !reached && max_sa > 0 {
        if calc_pmt(max_sa, chosen_rate_m, chosen_n)? <= target {
            let mut lo = 0i64;
            let mut hi = max_sa;
            let mut best = max_sa;
            while lo <= hi {
                let mid = lo + (hi - lo) / 2;
                if calc_pmt(mid, chosen_rate_m, chosen_n)? <= target {
                    best = mid;
                    hi = mid - 1;
                } else {
                    lo = mid + 1;
                }
            }
            chosen_sa = best;
            reached = true;
        } else {
            chosen_sa = max_sa;
        }
    }

    let proposed_change = make_change(chosen_sa, chosen_rate_m, chosen_n);
    let rec = terms(chosen_sa, chosen_rate_m, chosen_n)?;

    Ok(FindModificationTermsReport {
        core_version: env!("CARGO_PKG_VERSION").to_string(),
        loan_id: input.loan.id.clone(),
        reached_target: reached && rec.payment_cents <= target,
        target_payment_cents: target,
        achieved_payment_cents: rec.payment_cents,
        annual_rate_pct: rec.annual_rate_pct,
        payments: rec.payments,
        new_principal_cents: rec.new_principal_cents,
        set_aside_cents: rec.set_aside_cents,
        last_due_date: rec.last_due_date.clone(),
        last_payment_cents: rec.last_payment_cents,
        total_remaining_interest_cents: rec.total_remaining_interest_cents,
        proposed_change,
    })
}
