use crate::calendar::DayCountConvention;
use crate::date::{days_in_month, Ymd};
use crate::dsi::{AccrualStretchLine, DsiInterestRoundingRule};
use crate::rounding::RoundingMode;
use crate::tila::TilaDisclosure;
use serde::{Deserialize, Serialize};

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

    /// The two due days after a new agreement: the old pair when the first new bill falls on one of its days, else the pair that goes with that day.
    pub(crate) fn semi_monthly_pair_after(pair: [u8; 2], first_due: Ymd) -> [u8; 2] {
        let last = days_in_month(first_due.year, first_due.month);
        if pair.iter().any(|&d| d.min(last) == first_due.day) {
            pair
        } else {
            Self::default_semi_monthly_pair(first_due.day)
        }
    }

    /// The due day that says how the end of a month counts under 30/360 (#42). A twice-a-month schedule has two due days, and the later one is the one
    /// that can fall on a month end: with `[15, 31]` the bill due on February 28 is due on day 30, whatever day the loan started on (#201, #210).
    pub(crate) fn month_end_due_day(self, convention: DayCountConvention, due_day: u8, pair: [u8; 2]) -> u8 {
        let thirty_360 = matches!(convention, DayCountConvention::Thirty360 | DayCountConvention::Thirty360Us);
        if self == PaymentFrequency::SemiMonthly && thirty_360 {
            pair[0].max(pair[1])
        } else {
            due_day
        }
    }

    /// Whether `start..due` is one whole period. The due day counts only when the period starts on it
    /// (Feb 28 -> Mar 31 with due day 31), so Jan 1 -> Feb 15 and Jan 15 -> Feb 1 aren't whole months (#143).
    pub fn is_whole_period(self, start: Ymd, due: Ymd, due_day: u8, pair: [u8; 2]) -> bool {
        let last = days_in_month(start.year, start.month);
        match self {
            PaymentFrequency::Monthly => {
                start.day == due_day.min(last) && start.add_months(1, Some(due_day)) == due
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

/// Rule controlling when regular payments reduce the interest-bearing balance on
/// `MONTHLY_ON_BALANCE` loans (#178).
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RegularPaymentCountRule {
    /// Default: regular payments reduce the interest-bearing balance on the date received.
    #[default]
    Received,
    /// Fannie/Freddie-style monthly note: each scheduled bill's principal leaves the interest-bearing
    /// balance on its due date whether paid yet or not (a late bill costs a late fee, no extra interest).
    /// Extra principal (`applyTo: ['PRINCIPAL']`) still lowers the balance immediately.
    /// After the last due date, any remaining principal accrues on the full balance.
    DueDate,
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

/// What a payoff gives back of months an early payment was charged ahead for (#56, #74).
/// In JSON `false`, `"SAME_DAY"` or `true`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum UnusedDaysCredit {
    #[default]
    None,
    /// Only what a payment on the payoff day itself was charged ahead.
    SameDay,
    All,
}

impl From<bool> for UnusedDaysCredit {
    fn from(on: bool) -> Self {
        if on { UnusedDaysCredit::All } else { UnusedDaysCredit::None }
    }
}

impl UnusedDaysCredit {
    pub fn is_on(self) -> bool {
        self != UnusedDaysCredit::None
    }
}

impl Serialize for UnusedDaysCredit {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            UnusedDaysCredit::None => serializer.serialize_bool(false),
            UnusedDaysCredit::All => serializer.serialize_bool(true),
            UnusedDaysCredit::SameDay => serializer.serialize_str("SAME_DAY"),
        }
    }
}

impl<'de> Deserialize<'de> for UnusedDaysCredit {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        enum Word {
            #[serde(rename = "SAME_DAY")]
            SameDay,
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Helper {
            Flag(bool),
            Word(Word),
        }
        Ok(match Helper::deserialize(deserializer)? {
            Helper::Flag(on) => on.into(),
            Helper::Word(Word::SameDay) => UnusedDaysCredit::SameDay,
        })
    }
}

/// Interest an early payment was charged for a month that isn't over yet.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ChargedAhead {
    pub(crate) paid_on: Ymd,
    pub(crate) from: Ymd,
    pub(crate) due: Ymd,
    pub(crate) principal: i64,
    pub(crate) interest: i64,
    /// How many balance changes were known when the month was charged.
    pub(crate) changes_seen: usize,
}

impl ChargedAhead {
    /// The month's unused part on `day`: what was charged less what its days so far cost.
    pub(crate) fn unused_on(
        &self,
        day: Ymd,
        rule: UnusedDaysCredit,
        cost_through: impl Fn(&Self) -> Result<i64, String>,
    ) -> Result<i64, String> {
        let gives_back = match rule {
            UnusedDaysCredit::None => false,
            UnusedDaysCredit::SameDay => self.paid_on == day,
            UnusedDaysCredit::All => true,
        };
        if !gives_back || self.due <= day {
            return Ok(0);
        }
        let used = if day > self.from { cost_through(self)? } else { 0 };
        Ok((self.interest - used).max(0))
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
    /// as if the payment had been smaller from its original `effectiveDate`. The guides call it `REVERSAL`.
    #[serde(alias = "REVERSAL")]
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
    #[serde(rename = "RULE_OF_78", alias = "RULE_OF78")]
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
    #[serde(default = "crate::calendar::rate_not_given", skip_serializing_if = "crate::calendar::is_rate_not_given")]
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
    /// True when this rate step was planned and disclosed at origination (included in TILA
    /// Regulation Z Appendix J disclosure and APR, #211).
    #[serde(default)]
    pub planned_at_origination: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingPaymentOverride {
    pub period: u32,
    pub payment_cents: i64,
    #[serde(default)]
    pub reason: String,
    /// True when this payment override was planned and disclosed at origination (included in TILA
    /// Regulation Z Appendix J disclosure and APR, #211).
    #[serde(default)]
    pub planned_at_origination: bool,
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

pub(super) fn is_late_per_term_fee(f: &ServicingFeeItem) -> bool {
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

pub(super) fn default_one_u32() -> u32 {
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
        #[serde(default = "crate::calendar::rate_not_given", skip_serializing_if = "crate::calendar::is_rate_not_given")]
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
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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
    /// The bill was paid, and a refund opened it again on this day: days past due count from here, not from `dueDate` (#158).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub past_due_since: Option<String>,
    /// True when this bill was already satisfied for delinquency/late-fee status under
    /// `delinquencyThresholdPctBps` (Rule `L-1`, e.g. 90% rule) prior to handoff (#236).
    /// Preserves mid-life handoff continuity without forgiving `remainingCents`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delinquency_satisfied: Option<bool>,
    /// With `delinquencyThresholdPctBps`: what the bill still needs to count as paid, when that is less than `remainingCents`.
    /// A payment that counted for all of an earlier bill was partly free for this one (#367).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delinquency_remaining_cents: Option<i64>,
    /// Original scheduled `totalDueCents` of this bill before partial payment (or Rule L-1 tolerance
    /// base for a woken `$0.00` maturity bill), preserved across handoffs (#259).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_total_due_cents: Option<i64>,
    /// Manual or auto `LATE` fee cents already charged for this bill before handoff (#319 Point 2),
    /// preventing duplicate auto late-fee assessment after handoff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charged_late_fee_cents: Option<i64>,
}

/// Dated mid-period principal split delta carried across `MONTHLY_ON_BALANCE` handoffs (#319 Point 3).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingOpeningSplitDelta {
    pub date: String,
    pub delta_cents: i64,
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
    /// Unallocated borrower overpayment credit held on the account as of `asOf` (#350).
    #[serde(default)]
    pub unallocated_overpayment_cents: i64,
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
    /// Optional 30/360 US 31st-day clamping flag for the opening active period (`currentPeriodStart -> nextDueDate`),
    /// emitted on `closingSnapshot` when a mid-life `MODIFY` or schedule transition inherits a different
    /// 31st-day clamping rule than `us30_period_clamps_31st(currentPeriodStart, nextDueDate, currentPeriodAnchorDay)` (#271).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_period_clamp_31st: Option<bool>,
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
    /// Mid-period balance split anchor date (`YYYY-MM-DD`) carried across `closingSnapshot -> opening` handoffs (#158).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_period_split_date: Option<String>,
    /// Pre-split accrued interest (`>= 0`, cents) through `currentPeriodSplitDate` for exact mid-month handoff (#158).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_period_pre_split_interest_cents: Option<i64>,
    /// `MONTHLY_ON_BALANCE`: pre-split accrued interest (`>= 0`, cents) through `currentPeriodSplitDate`
    /// under the whole-period day share (`segDays / (periodDays * periodsPerYear)`), emitted only when
    /// a split non-suspended whole period is handed off mid-period and it differs from
    /// `currentPeriodPreSplitInterestCents` (#216).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_period_pre_split_whole_share_interest_cents: Option<i64>,
    /// Principal earning interest from `currentPeriodSplitDate` forward on `AMORTIZED` mid-period handoffs (#158).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_period_stub_principal_cents: Option<i64>,
    /// `MONTHLY_ON_BALANCE`: exact dated mid-period balance split deltas inside the open billing
    /// period prior to `asOf`, enabling bit-for-bit replay of `WHOLE`-mode mid-month splits (e.g.
    /// `ADD_TO_PRINCIPAL` followed by same-month payment) across handoffs (#319 Point 3).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub current_period_split_deltas: Vec<ServicingOpeningSplitDelta>,
    /// Active regular payment as of `asOf` carried across `closingSnapshot -> opening` handoffs (#158).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regular_payment_cents: Option<i64>,
    /// Pure single-period scheduled interest of the first future bill when a mid-period balance/rate/modification
    /// change rebuilt it before handoff (all 3 billing models; #158, #193).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_period_scheduled_interest_cents: Option<i64>,
    /// `MONTHLY_ON_BALANCE`: the rate the open month counts at, when the contract rate changed inside that month (#168).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_period_annual_rate_pct: Option<f64>,
    /// `DAILY_SIMPLE_INTEREST`: the part of `unpaidInterestCents` earned since the last due date. `MONTHLY_ON_BALANCE`: the part a
    /// payment ahead of the due date was charged for the open month and didn't pay. A skip of the open month that is agreed after
    /// the handoff moves (`AT_END`) or waives (`WAIVED`) this part too (#168, #378).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_period_unpaid_interest_cents: Option<i64>,
    /// `DAILY_SIMPLE_INTEREST`: the interest earned since the last due date that payments have already paid. `MONTHLY_ON_BALANCE`:
    /// the interest of the open month that a payment ahead of the due date paid. If the open month is skipped by an agreement
    /// after the handoff (`WAIVED`, `AT_END`), this part goes on principal, as on a loan that was never handed over (#365, #378).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_period_paid_interest_cents: Option<i64>,
    /// `AMORTIZED`: future bills fully paid ahead of their due date before handoff, so unearned interest counts down day-by-day (#168 Case 8).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prepaid_future_periods: Vec<ServicingOpeningPrepaidPeriod>,
    /// Changes agreed before the handoff for a bill after it (`SKIP`, `PAYMENT`, `TERM`, or `RATE` with later `firstDueDate`).
    /// With a pending `SKIP`, `nextDueDate` is the skipped bill at the latest, `paidAheadCents` holds all the money on the bills
    /// from there on, `paymentsLeft` leaves out the payment that an extending skip adds at the end, and waiting interest carries
    /// in full (so `unpaidInterestCents` can go below zero by the portion already paid) (#193). With a pending `TERM`, or a `RATE`
    /// that recalculates the payment later, the numbers are the ones without the pending `TERM`/`RATE` (`RATE` treated as `KEEP`)
    /// while preserving non-`TERM`-created pending skips. The next run applies them as if they were in `changes`. One with the
    /// same `id` in `changes` wins (#169).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_changes: Vec<ServicingChange>,
    /// Payments that arrived on or before `asOf` and are held until their due date (`earlyInstallments: 'ON_DUE_DATE'`). They
    /// are in none of the amounts above. The next run books them on that day, as if they were in `deposits`. One with the same
    /// `id` in `deposits` wins.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held_payments: Vec<ServicingDeposit>,
    /// With `originationFeeRebateMethod`: the first day of the loan as signed. The refund of the fee goes by the whole loan,
    /// not by what is left of it on `asOf`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_start_date: Option<String>,
    /// With `originationFeeRebateMethod`: all due dates of the loan before `nextDueDate`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub earlier_due_dates: Vec<String>,
    /// `MONTHLY_ON_BALANCE` with `regularPaymentsCountFrom: 'DUE_DATE'`: billed principal already stepped out of the interest basis (#178).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_billed_principal_cents: Option<i64>,
    /// `AMORTIZED` only: positive unbilled added interest (`interestAdjustments > 0`) carried
    /// across a mid-loan handoff so it is collected before bill principal without being
    /// capitalized into the post-handoff bill schedule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_interest_cents: Option<i64>,
    /// `MONTHLY_ON_BALANCE` only: billing frequency of the open transition period when a `FREQUENCY`
    /// change took effect mid-period so the open period keeps its original whole-period rate across handoffs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_period_payment_frequency: Option<PaymentFrequency>,
    /// Active payment frequency in force as of `asOf` (e.g. after a `FREQUENCY` change), carried across handoffs (#187).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_frequency: Option<PaymentFrequency>,
    /// `MONTHLY_ON_BALANCE` only: true when the open transition period (e.g. after mid-month `MODIFY`/`FREQUENCY`)
    /// must be billed by days without a whole-period cap across handoffs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub current_period_forced_by_days: bool,
    /// The same loan on `asOf` as if no late fee had ever been charged, when late fees took money from it.
    /// With `lateFeeRule` and `antiPyramiding`, the next run works out its late fees on this state so an
    /// earlier late fee never makes a later one bigger (#293).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub without_late_fees: Option<Box<ServicingOpeningState>>,
    /// Payment amount of the first post-handoff bill (`nextDueDate`) when it differs from
    /// `regularPaymentCents` (e.g. a partially-paid bill that kept its prior amount when a
    /// rate or term recalculation changed later bills, #381 Point 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_period_payment_cents: Option<i64>,
    /// Number of consecutive post-handoff bills starting at `nextDueDate` that use
    /// `currentPeriodPaymentCents` when more than one paid-ahead bill kept a prior amount
    /// after a recalculation (defaults to `1` when omitted, #381).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_period_payment_count: Option<u32>,
    /// With `delinquencyThresholdPctBps`: extra delinquency-status credit already carried forward
    /// onto `nextDueDate` (and later bills) beyond `paidAheadCents` when earlier payments satisfied
    /// bills within the percentage threshold (#381 Point 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delinquency_paid_ahead_cents: Option<i64>,
}

/// Fully-paid future `AMORTIZED` period carried across `closingSnapshot -> opening` handoffs (#168 Case 8).
/// `MONTHLY_ON_BALANCE`: a month an early payment was charged ahead for, from the last day its balance changed.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicingOpeningPrepaidPeriod {
    pub period_start: String,
    pub due_date: String,
    pub opening_balance_cents: i64,
    pub paid_interest_cents: i64,
    /// `MONTHLY_ON_BALANCE`: the day of the early payment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charged_on: Option<String>,
    /// `AMORTIZED`: true when this prepaid future period is an interest-only period whose
    /// interest still lowers if later principal payments arrive before its due date (#381 Point 4).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interest_only: bool,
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

pub(super) fn default_term_recalc() -> TermChangePaymentRule {
    TermChangePaymentRule::Recalculate
}

pub(super) fn default_true() -> bool {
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
    #[serde(default = "crate::calendar::rate_not_given", skip_serializing_if = "crate::calendar::is_rate_not_given")]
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
    /// Apply waterfall per bill (`PER_BILL`, default for `AMORTIZED`) or across all due bills (`ALL_DUE_BILLS`, default for `DAILY_SIMPLE_INTEREST` / `MONTHLY_ON_BALANCE`).
    /// Passing `PER_BILL` explicitly on `DAILY_SIMPLE_INTEREST` or `MONTHLY_ON_BALANCE` fails closed (#36, #211).
    #[serde(default)]
    pub waterfall_scope: Option<WaterfallScope>,
    /// Count early installments on receipt date (`ON_RECEIPT`, default) or on due date (`ON_DUE_DATE`, #36).
    #[serde(default)]
    pub early_installments: EarlyInstallmentRule,
    /// Optional small-balance write-off threshold at maturity in cents (e.g., `500` = $5.00, #36).
    #[serde(default)]
    pub small_balance_cents: i64,
    /// Optional delinquency tolerance threshold in cents: unpaid past-due bills with `remainingDueCents <= delinquencyThresholdCents`
    /// do not accrue `daysPastDue`, do not mark the loan past due, and do not trigger `lateFeeRule` fees (default `0`, off).
    /// Unpaid cents are never forgiven and remain in `remainingDueCents` and `payoffQuoteCents`.
    #[serde(default)]
    pub delinquency_threshold_cents: i64,
    /// Optional delinquency satisfaction rule in basis points (`1..=10_000`, e.g., `9000` = 90% paid satisfies the bill for DPD/late fees per 65 FR 36903, Rule `L-1`).
    /// Mutually exclusive with non-zero `delinquencyThresholdCents`.
    #[serde(default)]
    pub delinquency_threshold_pct_bps: Option<i64>,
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
    pub credit_unused_days_on_payoff: UnusedDaysCredit,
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
    /// When `true`, `evaluateServicingLoan` runs `certifyServicingLoan` invariants over the full
    /// unfiltered report and attaches the resulting `ProofCertificateV1` as `report.certificate`
    /// (zero extra recursion for internal sub-evaluations).
    #[serde(default)]
    pub certify: bool,
    /// `MONTHLY_ON_BALANCE` only: when regular payments leave the interest-bearing balance (`'RECEIVED'` default, or `'DUE_DATE'`, #178).
    #[serde(default)]
    pub regular_payments_count_from: RegularPaymentCountRule,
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
            waterfall_scope: None,
            early_installments: EarlyInstallmentRule::OnReceipt,
            small_balance_cents: 0,
            delinquency_threshold_cents: 0,
            delinquency_threshold_pct_bps: None,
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
            credit_unused_days_on_payoff: UnusedDaysCredit::None,
            interest_rounding_rule: DsiInterestRoundingRule::PerPayment,
            first_due_date: None,
            due_day: None,
            due_days: None,
            recalculate_after_interest_only: false,
            late_fee_rule: None,
            amounts_asked: Vec::new(),
            include: None,
            certify: false,
            regular_payments_count_from: RegularPaymentCountRule::Received,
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
    /// Only for the closing snapshot: this bill was written again when a refund or an advance reopened a paid-off loan (#291).
    #[serde(skip)]
    pub(crate) reopened: Option<ReopenedBill>,
    /// Only for the certificate: taken off this due bill later, at the end because less is owed than the open bills asked for, or
    /// by a `RE_AGE` (#361). On its due date the bill asked for `totalDueCents` plus this.
    #[serde(skip)]
    pub(crate) cut_cents: i64,
}

/// Internal snapshot metadata for a bill rewritten when a payoff was reopened (#291).
#[derive(Clone, Copy, Debug)]
pub(crate) struct ReopenedBill {
    /// Money on the bill from before that day, less the part covered by kept money (#153).
    pub(super) settled_cents: i64,
    /// New bill's opening balance and interest; the payoff's own bill still shows `shown_opening_cents`.
    pub(super) opening_balance_cents: i64,
    pub(super) interest_cents: i64,
    pub(super) shown_opening_cents: i64,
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
    /// Total payoff balance owed when the loan is open, non-canceled, and strictly past its last
    /// non-zero due date (`0` otherwise). Helps servicers spot matured loans even when a tolerance
    /// rule keeps `daysPastDue == 0` (#241).
    #[serde(default)]
    pub matured_balance_cents: i64,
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
    /// Principal balance that daily payoff interest accrues on as of `snapshotDate` (#238).
    /// Equals `remainingPrincipalCents` on `DAILY_SIMPLE_INTEREST` and `MONTHLY_ON_BALANCE`, and
    /// reflects the scheduled balance on `AMORTIZED` (which can exceed `remainingPrincipalCents`
    /// after extra principal payments). Zero when paid in full or cancelled.
    #[serde(default)]
    pub payoff_accrual_principal_cents: i64,
    /// Canonical maturity date of the loan: the term's last scheduled due date (`bill_dates.last()`,
    /// ADR 0016). Shared across `maturedBalanceCents`, `post_maturity_interest_cents`,
    /// `ProofCertificateV1`, and CI laws. `None` only when the loan has no bills.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maturity_date: Option<String>,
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
    /// Runtime invariant certificate attached when `input.certify` is `true` (or batch `options.certify` is `true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certificate: Option<crate::formal_proofs::ProofCertificateV1>,
    /// Optional section filter from `input.include`; when `Some`, unrequested sections are omitted
    /// from serialized JSON instead of emitting zero-filled stubs (#145 Small #11).
    #[serde(skip)]
    pub(crate) included_sections: Option<Vec<ServicingReportSection>>,
    /// Day and amount of each new payment that was worked out, those after `snapshotDate` included (#363).
    #[serde(skip)]
    pub(crate) new_payments: Vec<(Ymd, i64)>,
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
            matured_balance_cents: 0,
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
        if let Some(ref cert) = self.certificate {
            map.serialize_entry("certificate", cert)?;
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
    /// When `true`, certifies every succeeded loan in the portfolio and attaches `report.certificate`.
    #[serde(default)]
    pub certify: bool,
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

impl ServicingChange {
    pub(crate) fn effective_date(&self) -> &str {
        match self {
            ServicingChange::Skip { effective_date, .. }
            | ServicingChange::DueDate { effective_date, .. }
            | ServicingChange::Payment { effective_date, .. }
            | ServicingChange::Rate { effective_date, .. }
            | ServicingChange::Term { effective_date, .. }
            | ServicingChange::AccrualSuspend { effective_date, .. }
            | ServicingChange::AccrualResume { effective_date, .. }
            | ServicingChange::Forgive { effective_date, .. }
            | ServicingChange::ReAge { effective_date, .. }
            | ServicingChange::Cancel { effective_date, .. }
            | ServicingChange::AddToPrincipal { effective_date, .. }
            | ServicingChange::SetAside { effective_date, .. }
            | ServicingChange::Modify { effective_date, .. }
            | ServicingChange::Frequency { effective_date, .. } => effective_date,
        }
    }

    pub(crate) fn entered_date(&self) -> &Option<String> {
        match self {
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
        }
    }

    pub(crate) fn id(&self) -> &str {
        match self {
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
            | ServicingChange::Frequency { id, .. } => id,
        }
    }
}

/// The input with `opening.pendingChanges` moved into `changes` (#169) and `opening.heldPayments` into `deposits` (#330).
/// A loan without a rate of its own goes on with the rate of `opening` (#333).
/// Deduplicates pending entries against caller-supplied `input.changes` IDs (caller wins),
/// while preserving any duplicate IDs within `pendingChanges` or within `changes` for `validate_unique_ids`.
pub(crate) fn with_pending_changes(input: &ServicingLoanInput) -> std::borrow::Cow<'_, ServicingLoanInput> {
    let merged = merge_opening(input);
    match with_skipped_month_paid_back(&merged) {
        Some(paid_back) => std::borrow::Cow::Owned(paid_back),
        None => merged,
    }
}

/// Daily interest or `MONTHLY_ON_BALANCE`, taken over in the middle of a month that a later agreement skips: a month that is
/// `WAIVED` or `AT_END` asks for no interest now, so what payments before the handoff paid of it was a payment of principal (#365, #378).
/// With `regularPaymentsCountFrom: 'DUE_DATE'` the open rest of the skipped bill is no billed principal any more.
fn with_skipped_month_paid_back(input: &ServicingLoanInput) -> Option<ServicingLoanInput> {
    let monthly = match input.billing_model {
        BillingModel::DailySimpleInterest => false,
        BillingModel::MonthlyOnBalance => true,
        BillingModel::Amortized => return None,
    };
    let op = input.opening.as_ref()?;
    // Leave out-of-range values intact so `setup.rs` validation rejects them fail-closed.
    if op
        .current_period_paid_interest_cents
        .is_some_and(|v| !(0..=crate::MAX_MONETARY_CENTS).contains(&v))
        || op
            .current_period_unpaid_interest_cents
            .is_some_and(|v| !(0..=crate::MAX_MONETARY_CENTS).contains(&v))
    {
        return None;
    }
    let paid = op
        .current_period_paid_interest_cents
        .unwrap_or(0)
        .min(op.principal_cents.max(0));
    // Monthly: the rest of the interest that this month was charged ahead. Daily interest finds it by itself.
    let unpaid = op
        .current_period_unpaid_interest_cents
        .filter(|_| monthly)
        .unwrap_or(0)
        .min(op.unpaid_interest_cents.max(0));
    let (as_of, snapshot) = (Ymd::parse(&op.as_of)?, Ymd::parse(&input.snapshot_date)?);
    // Only a month that was charged ahead of its due date has billed its principal already.
    let billed = op
        .open_billed_principal_cents
        .filter(|_| {
            monthly
                && op
                    .interest_charged_through
                    .as_deref()
                    .and_then(Ymd::parse)
                    .is_some_and(|d| d > as_of)
        })
        .map(|open| open.min(op.unpaid_bills_principal()));
    if paid == 0 && unpaid == 0 && (billed.is_none() || billed == op.open_billed_principal_cents) {
        return None;
    }
    let known_on = input.as_known_on_date.as_deref().and_then(Ymd::parse);
    let (_, _, skip_id, interest) = input
        .changes
        .iter()
        .enumerate()
        .filter_map(|(idx, c)| match c {
            ServicingChange::Skip {
                id,
                effective_date,
                entered_date,
                due_date,
                interest,
                ..
            } if *due_date == op.next_due_date => {
                let eff = Ymd::parse(effective_date)?;
                if as_of < eff
                    && eff <= snapshot
                    && super::helpers::event_known_on(entered_date, known_on).unwrap_or(false)
                {
                    Some((eff, idx, id, *interest))
                } else {
                    None
                }
            }
            _ => None,
        })
        .max_by_key(|&(eff, idx, ..)| (eff, idx))?;
    let at_end = interest == SkipInterestRule::AtEnd;
    let goes_back = at_end || interest == SkipInterestRule::Waived;
    if !goes_back && !monthly {
        return None;
    }
    // A bill that was paid in full before the skip was agreed is not skipped, so its month keeps its interest.
    let mut as_given = input.clone();
    let given = as_given.opening.as_mut()?;
    given.current_period_paid_interest_cents = None;
    given.current_period_unpaid_interest_cents =
        given.current_period_unpaid_interest_cents.filter(|_| !monthly);
    given.open_billed_principal_cents = billed.or(given.open_billed_principal_cents);
    as_given.include = Some(vec![
        ServicingReportSection::Bills,
        ServicingReportSection::Warnings,
    ]);
    as_given.certify = false;
    as_given.amounts_asked.clear();
    if super::engine::evaluate_servicing_loan_no_skip_paid_back(&as_given).is_ok_and(|r| {
        r.warnings
            .iter()
            .any(|w| w.code == "SKIP_ALREADY_PAID" && w.id.as_deref() == Some(skip_id.as_str()))
    }) {
        return None;
    }
    let mut out = input.clone();
    let o = out.opening.as_mut()?;
    o.current_period_paid_interest_cents = None;
    o.current_period_unpaid_interest_cents =
        o.current_period_unpaid_interest_cents.filter(|_| !monthly);
    o.open_billed_principal_cents = billed.or(o.open_billed_principal_cents);
    if goes_back {
        o.principal_cents = o.principal_cents.saturating_sub(paid);
        o.unpaid_interest_cents = o.unpaid_interest_cents.saturating_sub(unpaid);
    }
    if at_end && monthly {
        o.at_end_deferred_interest_cents = o
            .at_end_deferred_interest_cents
            .saturating_add(paid)
            .saturating_add(unpaid);
    } else if at_end {
        o.unpaid_interest_cents = o.unpaid_interest_cents.saturating_add(paid);
        o.current_period_unpaid_interest_cents =
            Some(o.current_period_unpaid_interest_cents.unwrap_or(0).saturating_add(paid));
    } else if goes_back {
        for month in o
            .prepaid_future_periods
            .iter_mut()
            .filter(|month| month.due_date == o.next_due_date)
        {
            month.paid_interest_cents = 0;
        }
    }
    Some(out)
}

impl ServicingOpeningState {
    /// The principal that the bills due before the handoff still ask for.
    pub(super) fn unpaid_bills_principal(&self) -> i64 {
        self.unpaid_bills
            .iter()
            .map(|ub| {
                ub.remaining_principal_cents.unwrap_or_else(|| {
                    ub.remaining_cents
                        .saturating_sub(ub.remaining_interest_cents.unwrap_or(0))
                        .max(0)
                })
            })
            .fold(0i64, i64::saturating_add)
    }
}

pub(crate) fn merge_opening(input: &ServicingLoanInput) -> std::borrow::Cow<'_, ServicingLoanInput> {
    let rate_from_opening = |op: &ServicingOpeningState| {
        crate::calendar::is_rate_not_given(&input.annual_rate_bps)
            && input.annual_rate_pct.is_none()
            && (op.current_annual_rate_pct.is_some() || op.permanent_annual_rate_pct.is_some())
    };
    let Some(op) = input.opening.as_ref().filter(|op| {
        !op.pending_changes.is_empty()
            || !op.held_payments.is_empty()
            || rate_from_opening(op)
            || op.payment_frequency.is_some_and(|pf| pf != input.payment_frequency)
    }) else {
        return std::borrow::Cow::Borrowed(input);
    };
    let mut merged = input.clone();
    if rate_from_opening(op) {
        merged.annual_rate_bps = 0;
        merged.annual_rate_pct = op.permanent_annual_rate_pct.or(op.current_annual_rate_pct);
    }
    if let Some(pf) = op.payment_frequency {
        merged.payment_frequency = pf;
    }
    if !op.pending_changes.is_empty() {
        let op_as_of = Ymd::parse(&op.as_of);
        let mut changes = op.pending_changes.clone();
        changes.retain(|p| {
            if p.id().is_empty() {
                return true;
            }
            let Some(caller_dup) = input.changes.iter().find(|c| c.id() == p.id()) else {
                return true;
            };
            // Pre-solved pending Payment replacing a pre-handoff RATE RECALCULATE wins (#169 / S4).
            matches!(p, ServicingChange::Payment { .. })
                && matches!(
                    caller_dup,
                    ServicingChange::Rate {
                        effective_date,
                        payment: RateChangePaymentRule::Recalculate,
                        until: None,
                        ..
                    } if op_as_of.is_some_and(|ao| Ymd::parse(effective_date).is_some_and(|ed| ed <= ao))
                )
        });
        merged.changes.retain(|c| {
            c.id().is_empty() || !changes.iter().any(|p| p.id() == c.id())
        });
        changes.append(&mut merged.changes);
        merged.changes = changes;
        if let Some(op_mut) = merged.opening.as_mut() {
            // Keep non-empty-id skips (#193) and active temporary RATEs (#195) as markers that they were agreed before handoff.
            // The merge above deduplicates by id so a second pass is idempotent.
            op_mut
                .pending_changes
                .retain(|c| {
                    matches!(
                        c,
                        ServicingChange::Skip { .. } | ServicingChange::Rate { until: Some(_), .. }
                    ) && !c.id().is_empty()
                });
        }
    }
    // A payment that is still held was booked nowhere yet, so it is a payment of this run too.
    let held = merged.opening.as_mut().map(|op| std::mem::take(&mut op.held_payments)).unwrap_or_default();
    let held = held.into_iter().filter(|h| !input.deposits.iter().any(|d| d.id == h.id));
    merged.deposits.splice(0..0, held);
    std::borrow::Cow::Owned(merged)
}

